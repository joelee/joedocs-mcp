//! Approvals in the web interface (JD-173): what a document asks for, the
//! page that approves a request or sends feedback on it, the page that
//! withdraws an approval, and the Approvals tab.
//!
//! Only a signed-in user answers a request: a writer sends feedback, an
//! admin of the project approves too. An admin token's session reads the
//! tab. The tab lists every decision, oldest first, each an
//! `<article id="a<n>">`; a record that follows a person's approval and a
//! withdrawal show inside the approval they belong to, under their own
//! anchors (D-17).

use std::collections::HashMap;

use askama::Template;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::{ApprovalsRoute, Session, WebError, WebRequest, WebState, redirect, render};
use super::comments;
use super::document::{StoreResolver, href, refused, render_body, with_pele_policy};
use super::editing::{Editor, draft_key, may_in_any_set, send_id};
use super::{Chrome, Section, actor, link};
use crate::db::{ApprovalKind, ApprovalRow};
use crate::store::{
    self, AdminRefusal, Approval, ApprovalRequested, ApprovedText, Capability, DocumentInfo,
    RequestShown, Store,
};
use crate::web::key_names::{Author, KeyNames};

/// The page or the action of `route` on document `id`.
pub(crate) fn page(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
    route: ApprovalsRoute,
) -> Result<Response, WebError> {
    match route {
        ApprovalsRoute::Tab => list(store, state, request, session, id),
        ApprovalsRoute::Page => new_page(store, state, request, session, id),
        ApprovalsRoute::Approve => approve(store, state, request, session, id),
        ApprovalsRoute::Feedback => feedback(store, state, request, session, id),
        ApprovalsRoute::WithdrawPage(n) => withdraw_page(store, state, session, id, n),
        ApprovalsRoute::Withdraw(n) => withdraw(store, state, request, session, id, n),
    }
}

/// The tab's address, and the address an approval is sent to.
fn tab_href(id: &str) -> String {
    format!("/admin/documents/{id}/approvals")
}

/// The approval page's address for `file` (`None` for the main file).
fn page_href(id: &str, file: Option<&str>) -> String {
    link(&format!("{}/new", tab_href(id)), &[("file", file)])
}

/// The address feedback is sent to.
fn feedback_href(id: &str) -> String {
    format!("{}/feedback", tab_href(id))
}

/// The key of the draft of feedback on `file`'s request.
pub(crate) fn feedback_draft(session: &Session, id: &str, file: Option<&str>) -> String {
    let variant = file.map(|file| format!("?file={file}")).unwrap_or_default();
    draft_key(session, &feedback_href(id), &variant)
}

/// The Approvals tab's link, on every document (REQ-06).
pub(crate) struct ApprovalsTab {
    pub(crate) href: String,
    /// Its approvals that stand; one that follows another is the same
    /// decision, and is not counted.
    pub(crate) standing: u64,
}

/// The tab of document `id`, or `None` when its approvals cannot be read:
/// the page then shows without the tab.
pub(crate) fn tab(store: &Store, id: &str) -> Option<ApprovalsTab> {
    match store.standing_approvals(id) {
        Ok(standing) => Some(ApprovalsTab {
            href: tab_href(id),
            standing,
        }),
        Err(error) => {
            tracing::warn!(%error, "cannot read the approvals of {id}");
            None
        }
    }
}

/// A request for an approval, as a notice shows it.
pub(crate) struct Notice {
    /// The file that asks, with its page, when it is not the one shown.
    pub(crate) file: Option<(String, String)>,
    pub(crate) text: String,
    /// The approval page, for who may answer.
    pub(crate) answer: Option<String>,
}

/// The requests a page shows, and what its links to answer them say.
#[derive(Default)]
pub(crate) struct Outstanding {
    pub(crate) requests: Vec<Notice>,
    pub(crate) label: &'static str,
}

/// What `document` asks, for `session`: every file's request, or only
/// that of the file `only`. The page of an older revision, `pinned`, shows
/// none: only the latest one can be answered.
pub(crate) fn outstanding(
    store: &Store,
    session: &Session,
    document: &DocumentInfo,
    only: Option<&str>,
    pinned: Option<u64>,
) -> Outstanding {
    if pinned.is_some() {
        return Outstanding::default();
    }
    let may = |capability| may_in_any_set(session, &document.project, capability).is_ok();
    let answers = document.multifile && may(Capability::Write);
    let requests = store
        .approval_requests(&document.id)
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read what {} asks", document.id);
            Vec::new()
        })
        .into_iter()
        .filter(|request| only.is_none() || same_file(request.file.as_deref(), only))
        .map(|request| Notice {
            answer: answers.then(|| page_href(&document.id, request.file.as_deref())),
            file: request.file.filter(|_| only.is_none()).map(|file| {
                let page = href(&document.id, Some(&file), None, false);
                (file, page)
            }),
            text: request.text,
        })
        .collect();
    Outstanding {
        requests,
        label: if may(Capability::ManageProject) {
            "Approve or send feedback"
        } else {
            "Send feedback"
        },
    }
}

/// Whether two files of a document are the same one: paths compare
/// without case, `None` is the main file.
fn same_file(a: Option<&str>, b: Option<&str>) -> bool {
    a.map(str::to_lowercase) == b.map(str::to_lowercase)
}

/// The diff of `file` of `document` from revision `from`, to `to` or to
/// the latest.
fn diff_href(document: &DocumentInfo, file: Option<&str>, from: u64, to: Option<u64>) -> String {
    link(
        &format!("/admin/documents/{}/diff", document.id),
        &[
            ("from", Some(&from.to_string())),
            ("to", to.map(|to| to.to_string()).as_deref()),
            ("file", Some(file.unwrap_or(&document.title))),
        ],
    )
}

// --- The approval page ------------------------------------------------------

/// The request the page answers.
struct Asked {
    text: String,
    revision: u64,
    /// Who made it, their client and when, when the history says.
    by: Option<(Author, String, String)>,
    read_href: String,
    /// The last standing approval of the file.
    earlier: Option<Earlier>,
}

/// An approval of the file from before this request.
struct Earlier {
    id: String,
    href: String,
    revision: u64,
    /// What changed since; `None` when no revision came after it.
    changes: Option<String>,
}

/// What a refused form shows again.
#[derive(Default)]
struct Refused {
    /// A refusal of the page as a whole, with a link to what changed.
    page: Option<(String, Option<String>)>,
    /// A refusal of the code.
    code: Option<String>,
    /// A refusal of the feedback's text.
    feedback: Option<String>,
    note: String,
    content: String,
}

#[derive(Template)]
#[template(path = "approval_form.html")]
struct ApprovalForm<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    document: &'a DocumentInfo,
    file: Option<&'a str>,
    /// `None` when the file asks for nothing now.
    asked: Option<Asked>,
    /// Whether the person may approve, not only send feedback.
    approves: bool,
    asks_code: bool,
    refused: Refused,
    /// The code's refusal, as `approval_code.html` reads it.
    code_error: Option<String>,
    /// The feedback's editor.
    editor: Editor<'a>,
    approve_href: String,
    feedback_href: String,
    back_href: String,
    max_bytes: usize,
}

impl ApprovalForm<'_> {
    /// The text typed for a request that is gone, to copy elsewhere.
    fn kept(&self) -> Option<&str> {
        [&self.refused.note, &self.refused.content]
            .into_iter()
            .map(String::as_str)
            .find(|text| !text.trim().is_empty())
    }
}

/// The live document `id`, whose requests `session` may answer with what
/// `capability` names.
fn answerable(
    store: &Store,
    session: &Session,
    id: &str,
    capability: Capability,
) -> Result<DocumentInfo, WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    may_in_any_set(session, &document.project, capability)?;
    if !document.multifile {
        return Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!(
                "{} is a single-file document from before 0.7.0, which cannot hold approvals: convert it first",
                document.id
            ),
        ));
    }
    Ok(document)
}

/// What `file` of `document` asks now.
fn request_of(
    store: &Store,
    document: &DocumentInfo,
    file: Option<&str>,
) -> Result<Option<ApprovalRequested>, WebError> {
    Ok(store
        .approval_requests(&document.id)
        .map_err(|e| refused(&e))?
        .into_iter()
        .find(|request| same_file(request.file.as_deref(), file)))
}

/// The facts of `request` the page shows.
fn asked(
    store: &Store,
    state: &WebState,
    document: &DocumentInfo,
    request: ApprovalRequested,
) -> Result<Asked, WebError> {
    let names = KeyNames::load(store, state.options.current_key_names)
        .map_err(|e| WebError::from_store(&e))?;
    // Who asked is a help, not a condition: without it the page still works.
    let by = store
        .who_asked(&document.id, &request)
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot say who asked for the approval of {}", document.id);
            None
        })
        .map(|info| (names.author(&info.author, None), info.client, info.at));
    let file = request.file.as_deref();
    let earlier = store
        .approvals(&document.id)
        .map_err(|e| refused(&e))?
        .into_iter()
        .rfind(|approval| {
            let now = approval
                .renamed_to
                .as_deref()
                .or(approval.record.file.as_deref());
            approval.stands()
                && approval.record.follows.is_none()
                && !matches!(approval.text, Some(ApprovedText::Gone(_)))
                && same_file(now, file)
        })
        .map(|approval| {
            let revision = approval.record.revision.unwrap_or(0);
            Earlier {
                href: format!("{}#a{}", tab_href(&document.id), approval.record.number),
                id: approval.id,
                revision,
                changes: (revision < request.revision)
                    .then(|| diff_href(document, file, revision, Some(request.revision))),
            }
        });
    Ok(Asked {
        read_href: href(&document.id, file, Some(request.revision), false),
        revision: request.revision,
        by,
        earlier,
        text: request.text,
    })
}

/// The page for `request` of `file` of `document`, with what `refusal`
/// keeps.
fn form_page(
    (store, state, session): (&Store, &WebState, &Session),
    document: &DocumentInfo,
    (file, request): (Option<&str>, Option<ApprovalRequested>),
    refusal: Refused,
    status: StatusCode,
) -> Result<Response, WebError> {
    let asked = request
        .map(|request| asked(store, state, document, request))
        .transpose()?;
    let content = refusal.content.clone();
    let editor = Editor::new(
        "feedback-text",
        "Feedback",
        &content,
        &document.project,
        feedback_draft(session, &document.id, file),
    )
    .of_document(&document.id)
    .rows(6)
    .refused(!content.is_empty());
    let page = ApprovalForm {
        title: &document.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        document,
        file,
        asked,
        approves: may_in_any_set(session, &document.project, Capability::ManageProject).is_ok(),
        asks_code: store.approvals_ask_for_a_code(),
        editor: if refusal.feedback.is_some() {
            editor
        } else {
            editor.unfocused()
        },
        code_error: refusal.code.clone(),
        refused: refusal,
        approve_href: tab_href(&document.id),
        feedback_href: feedback_href(&document.id),
        back_href: href(&document.id, file, None, false),
        max_bytes: crate::mcp::BODY_LIMIT,
    };
    Ok(render(status, &page))
}

/// `GET /admin/documents/{id}/approvals/new[?file=<path>]`: what the file
/// asks, and the forms that answer it.
fn new_page(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let document = answerable(store, session, id, Capability::Write)?;
    let file = request.query("file").filter(|file| !file.is_empty());
    let asked = request_of(store, &document, file)?;
    if let (Some(file), None) = (file, &asked) {
        store
            .get_file(&document.id, file, None)
            .map_err(|e| refused(&e))?;
    }
    form_page(
        (store, state, session),
        &document,
        (file, asked),
        Refused::default(),
        StatusCode::OK,
    )
}

/// The request as the page showed it, sent back by a form. A form changes
/// a text's line ends: the request is compared without them, and the store
/// is given it as it is written.
struct Sent<'a> {
    file: Option<&'a str>,
    text: String,
    revision: u64,
}

impl<'a> Sent<'a> {
    fn of(
        store: &Store,
        request: &'a WebRequest,
        document: &DocumentInfo,
    ) -> Result<Self, WebError> {
        let file = request.form("file").filter(|file| !file.is_empty());
        let ends = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n");
        let sent = request.form("request").unwrap_or("");
        Ok(Self {
            text: request_of(store, document, file)?
                .map(|now| now.text)
                .filter(|now| ends(now) == ends(sent))
                .unwrap_or_else(|| sent.to_owned()),
            revision: request
                .form("revision")
                .and_then(|revision| revision.parse().ok())
                .unwrap_or(0),
            file,
        })
    }

    fn shown<'s>(&'s self, document: &'s DocumentInfo) -> RequestShown<'s> {
        RequestShown {
            document_id: &document.id,
            file: self.file,
            text: &self.text,
            revision: self.revision,
        }
    }
}

/// `text` of a form's field, with the browser's line ends made `\n`.
fn text_of(request: &WebRequest, field: &str) -> String {
    request.form(field).unwrap_or("").replace("\r\n", "\n")
}

/// What a refused code says, or `None` when `error` is not about the code.
fn code_refusal(error: &store::Error) -> Option<String> {
    match error {
        store::Error::AdminRefused(AdminRefusal::Unauthorized) => Some(
            "That code is wrong, or was used already: wait for the next one your authenticator shows."
                .to_owned(),
        ),
        store::Error::AdminRefused(AdminRefusal::Locked { until, .. }) => Some(format!(
            "Too many wrong codes: your user is locked until {until}, for signing in too."
        )),
        store::Error::Invalid { field, message } if *field == "code" => Some(message.clone()),
        _ => None,
    }
}

/// `page` as the reply of `refusal`, saying when a locked user may try
/// again.
fn refused_with(refusal: WebError, error: &store::Error, mut page: Response) -> WebError {
    if let store::Error::AdminRefused(AdminRefusal::Locked { retry_after, .. }) = error
        && let Ok(value) = HeaderValue::from_str(&retry_after.to_string())
    {
        page.headers_mut().insert(header::RETRY_AFTER, value);
    }
    refusal.with_page(page)
}

/// The page again after `error` refused what `sent` answered: what was
/// typed is in `kept`, and the code is never sent back.
fn refuse(
    (store, state, session): (&Store, &WebState, &Session),
    document: &DocumentInfo,
    sent: &Sent<'_>,
    error: &store::Error,
    mut kept: Refused,
) -> WebError {
    let refusal = WebError::from_store(error);
    let now = match request_of(store, document, sent.file) {
        Ok(now) => now,
        Err(unreadable) => return unreadable,
    };
    kept.code = code_refusal(error);
    if let store::Error::RequestChanged { revision, .. } = error {
        // The page says it itself when nothing is asked any more.
        kept.page = now.as_ref().map(|_| {
            let what = sent.file.unwrap_or(&document.id);
            if *revision == sent.revision {
                (format!("{what} asks something else now."), None)
            } else {
                (
                    format!(
                        "{what} changed since you opened this page: it is at revision {revision} now."
                    ),
                    (sent.revision > 0 && sent.revision < *revision)
                        .then(|| diff_href(document, sent.file, sent.revision, Some(*revision))),
                )
            }
        });
    } else if kept.code.is_none() && kept.feedback.is_none() {
        kept.page = Some((refusal.message.clone(), None));
    }
    match form_page(
        (store, state, session),
        document,
        (sent.file, now),
        kept,
        refusal.status,
    ) {
        Ok(page) => refused_with(refusal, error, page),
        Err(unreadable) => unreadable,
    }
}

/// `POST /admin/documents/{id}/approvals` with the `file`, `request` and
/// `revision` the page showed, a `note` and the `code`: approves, and shows
/// the approval on the tab. A refusal shows the page again as the document
/// is now, with the note kept.
fn approve(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let document = answerable(store, session, id, Capability::ManageProject)?;
    let sent = Sent::of(store, request, &document)?;
    let note = text_of(request, "note");
    let approved = store.approve(
        &actor(session).with_user(&user.id),
        &sent.shown(&document),
        &note,
        request.form("code"),
    );
    match approved {
        Ok(done) => {
            let what = kept_or("approved", &document.id, &done.approval, done.cleared);
            Ok(redirect(&shown_at(&document.id, what, &done.approval)))
        }
        Err(error) => {
            let kept = Refused {
                note,
                ..Refused::default()
            };
            Err(refuse(
                (store, state, session),
                &document,
                &sent,
                &error,
                kept,
            ))
        }
    }
}

/// `POST /admin/documents/{id}/approvals/feedback` with the `file` and the
/// `request` the page showed and `content`: adds the comment, takes the
/// request off and shows the comment on its tab. A refusal shows the page
/// again with the text kept.
fn feedback(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let document = answerable(store, session, id, Capability::Write)?;
    let sent = Sent::of(store, request, &document)?;
    let content = comments::sent_text(request);
    let answered = store.send_feedback(
        &actor(session).with_user(&user.id),
        &sent.shown(&document),
        &content,
    );
    match answered {
        Ok(done) => {
            let comment = &done.comment;
            let what = kept_or("feedback", &document.id, &comment.comment_id, done.cleared);
            Ok(redirect(&comments::shown_at(
                &document.id,
                what,
                comment.number,
                send_id(request.form("draft_sent")),
            )))
        }
        Err(error) => {
            let changed = matches!(error, store::Error::RequestChanged { .. });
            let kept = Refused {
                feedback: (!changed).then(|| WebError::from_store(&error).message),
                content,
                ..Refused::default()
            };
            Err(refuse(
                (store, state, session),
                &document,
                &sent,
                &error,
                kept,
            ))
        }
    }
}

/// What the result page's address says was done: `what`, or its `-kept`
/// form when the request could not be taken off.
fn kept_or(
    what: &'static str,
    document: &str,
    answer: &str,
    cleared: Result<store::Changed, store::Error>,
) -> &'static str {
    match (cleared, what) {
        (Ok(_), what) => what,
        (Err(error), what) => {
            tracing::error!(
                %error,
                "{answer} was written, but the request of {document} was not taken off"
            );
            if what == "approved" {
                "approved-kept"
            } else {
                "feedback-kept"
            }
        }
    }
}

/// The tab at approval `id` of `document`, saying what was `done`.
fn shown_at(document: &str, done: &str, id: &str) -> String {
    let number = id.rsplit_once("-A").map_or("", |(_, number)| number);
    format!(
        "{}#a{number}",
        link(
            &tab_href(document),
            &[("done", Some(done)), ("approval", Some(number))]
        )
    )
}

// --- The Approvals tab ------------------------------------------------------

/// What became of an approved text, as the tab says it.
pub(crate) enum TextNow {
    Unchanged,
    /// Changed, with the diff.
    Changed(String),
    /// The file left the document at this revision.
    Gone(u64),
}

/// One approval as the tab and the withdraw page show it.
pub(crate) struct Shown {
    pub(crate) number: u64,
    pub(crate) id: String,
    /// Whether a signed-in user made it; an API key recorded it if not.
    pub(crate) by_user: bool,
    pub(crate) author: Author,
    pub(crate) client: String,
    pub(crate) at: String,
    /// The approver a key named, and the front matter key it did so in.
    pub(crate) stated: Option<(String, String)>,
    pub(crate) asked: Option<String>,
    /// The approved file as it was named; `None` for the main file.
    pub(crate) file: Option<String>,
    /// Its path now, when it was renamed since.
    pub(crate) renamed_to: Option<String>,
    pub(crate) revision: u64,
    pub(crate) revision_href: String,
    pub(crate) text: TextNow,
    /// The role of the user who approved.
    pub(crate) role: String,
    /// Whether their authenticator code was checked.
    pub(crate) by_code: bool,
    /// The note, rendered as documents are; empty without one.
    pub(crate) note: String,
    /// The records of the same decision that follow it (D-17).
    pub(crate) followers: Vec<Shown>,
    pub(crate) withdrawn: Option<Withdrawn>,
    /// The withdraw page, for who may.
    pub(crate) withdraw: Option<String>,
}

/// How an approval was withdrawn.
pub(crate) struct Withdrawn {
    pub(crate) number: u64,
    pub(crate) id: String,
    pub(crate) by: Author,
    pub(crate) at: String,
    pub(crate) by_code: bool,
    /// As it was typed: one line of plain text.
    pub(crate) reason: String,
}

/// What the cards of a page need besides the records.
struct Cards<'a> {
    store: &'a Store,
    state: &'a WebState,
    session: &'a Session,
    document: &'a DocumentInfo,
    names: KeyNames,
    needs_pele: bool,
    highlight: Option<&'static str>,
}

impl<'a> Cards<'a> {
    fn new(
        store: &'a Store,
        state: &'a WebState,
        session: &'a Session,
        document: &'a DocumentInfo,
    ) -> Result<Self, WebError> {
        Ok(Self {
            names: KeyNames::load(store, state.options.current_key_names)
                .map_err(|e| WebError::from_store(&e))?,
            store,
            state,
            session,
            document,
            needs_pele: false,
            highlight: None,
        })
    }

    /// The note `text`, rendered; empty for none.
    fn markdown(&mut self, text: &str) -> String {
        if text.trim().is_empty() {
            return String::new();
        }
        let resolver = StoreResolver::of(self.store, self.document, &self.session.view);
        let rendered = render_body(self.store, self.state, text, &resolver);
        self.needs_pele |= rendered.needs_pele;
        self.highlight = self.highlight.or(super::document::highlight_src(&rendered));
        rendered.html
    }

    /// Whether the person may withdraw `record`: whoever approved it, and
    /// an admin of the project (D-14).
    fn may_withdraw(&self, record: &ApprovalRow) -> bool {
        may_withdraw(self.session, self.document, record).is_ok()
    }

    fn card(&mut self, approval: Approval) -> Shown {
        let record = approval.record;
        let id = &self.document.id;
        let file = record.file.as_deref();
        let revision = record.revision.unwrap_or(0);
        let now = approval.renamed_to.as_deref().or(file);
        Shown {
            withdraw: self
                .may_withdraw(&record)
                .then(|| format!("{}/{}/withdraw", tab_href(id), record.number)),
            revision_href: href(id, file, Some(revision), false),
            text: match approval.text {
                Some(ApprovedText::Unchanged) | None => TextNow::Unchanged,
                Some(ApprovedText::Changed) => {
                    TextNow::Changed(diff_href(self.document, now, revision, None))
                }
                Some(ApprovedText::Gone(revision)) => TextNow::Gone(revision),
            },
            number: record.number,
            id: approval.id,
            by_user: record.kind() == ApprovalKind::User,
            author: self
                .names
                .author(&record.author, record.author_key.as_deref()),
            note: self.markdown(&record.note),
            client: record.client,
            at: record.created_at,
            stated: record.stated_approver.zip(record.stated_in),
            asked: record.request,
            file: record.file,
            renamed_to: approval.renamed_to,
            revision,
            role: record.role.unwrap_or_default(),
            by_code: record.verified.as_deref() == Some("code"),
            followers: Vec::new(),
            withdrawn: None,
        }
    }

    fn withdrawal(&mut self, approval: Approval) -> Withdrawn {
        let record = approval.record;
        Withdrawn {
            number: record.number,
            id: approval.id,
            by: self
                .names
                .author(&record.author, record.author_key.as_deref()),
            by_code: record.verified.as_deref() == Some("code"),
            reason: record.note,
            at: record.created_at,
        }
    }

    /// The records as cards, one a decision: a record that follows another
    /// inside its card, and a withdrawal inside the card it ends.
    fn all(&mut self, approvals: Vec<Approval>) -> Vec<Shown> {
        let mut cards: Vec<Shown> = Vec::new();
        let mut places: HashMap<u64, usize> = HashMap::new();
        for approval in approvals {
            let record = &approval.record;
            let place = |number: Option<u64>| number.and_then(|n| places.get(&n).copied());
            if let Some(at) = place(record.withdraws) {
                cards[at].withdraw = None;
                cards[at].withdrawn = Some(self.withdrawal(approval));
            } else if let Some(at) = place(record.follows) {
                let follower = self.card(approval);
                cards[at].followers.push(follower);
            } else if record.kind() != ApprovalKind::Withdrawal {
                places.insert(record.number, cards.len());
                cards.push(self.card(approval));
            }
        }
        cards
    }
}

/// Whether `session` may withdraw `record` of `document`.
fn may_withdraw(
    session: &Session,
    document: &DocumentInfo,
    record: &ApprovalRow,
) -> Result<(), WebError> {
    let user = session.admin.user().map(|user| user.id.as_str());
    let own = user.is_some() && record.author_user.as_deref() == user;
    let needed = if own {
        Capability::Read
    } else {
        Capability::ManageProject
    };
    may_in_any_set(session, &document.project, needed)
}

#[derive(Template)]
#[template(path = "approvals.html")]
struct ApprovalsPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    document: &'a DocumentInfo,
    tab: ApprovalsTab,
    comments_tab: Option<comments::CommentsTab>,
    view_href: String,
    source_href: String,
    history_href: String,
    outstanding: Outstanding,
    approvals: Vec<Shown>,
    /// What the last action did, when the URL says, and its class.
    notice: Option<(String, &'static str)>,
    needs_pele: bool,
    /// highlight.js's address when a note has code for it.
    highlight: Option<&'static str>,
}

/// `GET /admin/documents/{id}/approvals`: the Approvals tab.
fn list(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    let approvals = store.approvals(&document.id).map_err(|e| refused(&e))?;
    let standing = store
        .standing_approvals(&document.id)
        .map_err(|e| refused(&e))?;
    let notice = notice(request, &approvals);
    let mut cards = Cards::new(store, state, session, &document)?;
    let approvals = cards.all(approvals);
    let (needs_pele, highlight) = (cards.needs_pele, cards.highlight);
    let page = ApprovalsPage {
        title: &document.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        tab: ApprovalsTab {
            href: tab_href(&document.id),
            standing,
        },
        comments_tab: comments::tab(store, &document.id),
        view_href: href(&document.id, None, None, false),
        source_href: href(&document.id, None, None, true),
        history_href: format!("/admin/documents/{}/history", document.id),
        outstanding: outstanding(store, session, &document, None, None),
        approvals,
        notice,
        needs_pele,
        highlight,
        document: &document,
    };
    let response = render(StatusCode::OK, &page);
    Ok(if needs_pele {
        with_pele_policy(response, state)
    } else {
        response
    })
}

/// The notice for `?done=<action>&approval=<n>`, from the record itself: a
/// link sent to someone else says who did it.
fn notice(request: &WebRequest, approvals: &[Approval]) -> Option<(String, &'static str)> {
    let number: u64 = request.query("approval")?.parse().ok()?;
    let approval = approvals.iter().find(|a| a.record.number == number)?;
    let record = &approval.record;
    let by = &record.author;
    let id = &approval.id;
    match (request.query("done")?, record.kind()) {
        ("approved", ApprovalKind::User) => Some((
            format!(
                "{id} recorded: {by} approved revision {}.",
                record.revision?
            ),
            "ok",
        )),
        ("approved-kept", ApprovalKind::User) => Some((
            format!(
                "{id} recorded, but the request could not be taken off: {} still asks. The server's log says why.",
                record.document_id
            ),
            "warn",
        )),
        ("withdrawn", ApprovalKind::Withdrawal) => Some((
            format!(
                "{}-A{} withdrawn by {by}, in {id}.",
                record.document_id, record.withdraws?
            ),
            "ok",
        )),
        _ => None,
    }
}

// --- The withdraw page ------------------------------------------------------

#[derive(Template)]
#[template(path = "approval_withdraw.html")]
struct WithdrawForm<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    document: &'a DocumentInfo,
    approval: Shown,
    action: String,
    reason: &'a str,
    /// The reason's refusal, or any but the code's.
    error: Option<String>,
    asks_code: bool,
    code_error: Option<String>,
    back_href: String,
    needs_pele: bool,
    highlight: Option<&'static str>,
}

/// Approval `number` of the live document `id`, which `session` may
/// withdraw.
fn withdrawable(
    store: &Store,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<(DocumentInfo, Approval), WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    let approval = format!("{}-A{number}", document.id);
    // Who may not withdraw it learns no more than the tab shows.
    if let Some(found) = store
        .approvals(&document.id)
        .map_err(|e| refused(&e))?
        .iter()
        .find(|approval| approval.record.number == number)
    {
        may_withdraw(session, &document, &found.record)?;
    }
    let approval = store
        .withdrawable(&approval)
        .map_err(|e| WebError::from_store(&e))?;
    Ok((document, approval))
}

/// The withdraw page for `approval`, with a refusal's `reason` and errors.
fn withdraw_form(
    (store, state, session): (&Store, &WebState, &Session),
    document: &DocumentInfo,
    approval: Approval,
    (reason, error, code_error): (&str, Option<String>, Option<String>),
    status: StatusCode,
) -> Result<Response, WebError> {
    let number = approval.record.number;
    let approvals = store.approvals(&document.id).map_err(|e| refused(&e))?;
    let mut cards = Cards::new(store, state, session, document)?;
    let mut shown = cards.card(approval);
    for follower in approvals {
        if follower.record.follows == Some(number) {
            let follower = cards.card(follower);
            shown.followers.push(follower);
        }
    }
    let (needs_pele, highlight) = (cards.needs_pele, cards.highlight);
    let page = WithdrawForm {
        title: &document.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        document,
        action: format!("{}/{number}/withdraw", tab_href(&document.id)),
        approval: shown,
        reason,
        error,
        asks_code: store.approvals_ask_for_a_code(),
        code_error,
        back_href: format!("{}#a{number}", tab_href(&document.id)),
        needs_pele,
        highlight,
    };
    let response = render(status, &page);
    Ok(if needs_pele {
        with_pele_policy(response, state)
    } else {
        response
    })
}

/// `GET /admin/documents/{id}/approvals/{n}/withdraw`: the withdraw page.
fn withdraw_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<Response, WebError> {
    let (document, approval) = withdrawable(store, session, id, number)?;
    withdraw_form(
        (store, state, session),
        &document,
        approval,
        ("", None, None),
        StatusCode::OK,
    )
}

/// `POST /admin/documents/{id}/approvals/{n}/withdraw` with `reason` and
/// `code`: withdraws it, and shows it on the tab. A refusal shows the page
/// again with the reason kept.
fn withdraw(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<Response, WebError> {
    let (document, approval) = withdrawable(store, session, id, number)?;
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let reason = text_of(request, "reason");
    let withdrawn = store.withdraw_approval(
        &actor(session).with_user(&user.id),
        &approval.id,
        &reason,
        request.form("code"),
    );
    match withdrawn {
        Ok(id) => Ok(redirect(&shown_at(&document.id, "withdrawn", &id))),
        Err(error) => {
            let refusal = WebError::from_store(&error);
            let code_error = code_refusal(&error);
            let message = code_error.is_none().then(|| refusal.message.clone());
            let page = withdraw_form(
                (store, state, session),
                &document,
                approval,
                (&reason, message, code_error),
                refusal.status,
            )?;
            Err(refused_with(refusal, &error, page))
        }
    }
}
