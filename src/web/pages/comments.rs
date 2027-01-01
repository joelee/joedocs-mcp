//! A document's comments (JD-137 REQ-13): the Comments tab, the comment
//! page that adds one or a reply, the edit page, and removal and restore.
//!
//! The tab lists every comment, oldest first, as it was when the page
//! loaded (D-11); each is an `<article id="c<n>">` (D-15). A signed-in user
//! adds comments and replies, and edits their own; an admin token's
//! session reads them and may remove and restore them, but cannot write
//! one (`403 user_required`, D-05). Every web session may remove and
//! restore (Q-39), in dialogs.

use std::collections::BTreeMap;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use jiff::Timestamp;

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, WebState, redirect, render};
use super::answer_cards::{Card, Why, cards};
use super::document::{StoreResolver, href, refused, render_body, with_pele_policy};
use super::editing::Editor;
use super::{Chrome, Section, actor, link, refused_with_link};
use crate::db::CommentRow;
use crate::document::front_matter;
use crate::store::{self, CommentsRequest, DocumentInfo, MAX_COMMENT_LIMIT, NewComment, Store};
use crate::web::key_names::{Author, KeyNames};

/// The Comments tab's link, on every document (JD-159 REQ-03).
pub(crate) struct CommentsTab {
    pub(crate) href: String,
    /// Its live comments; removed ones are not counted.
    pub(crate) live: usize,
}

/// The tab of document `id`, or `None` when its comments cannot be read:
/// the page then shows without the tab.
pub(crate) fn tab(store: &Store, id: &str) -> Option<CommentsTab> {
    let rows = match store.comments_of(id) {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "cannot read the comments of {id}");
            return None;
        }
    };
    Some(CommentsTab {
        href: tab_href(id),
        live: rows.iter().filter(|row| row.removed_at.is_none()).count(),
    })
}

fn tab_href(id: &str) -> String {
    format!("/admin/documents/{id}/comments")
}

/// The comment a reply answers.
pub(crate) struct ReplyLink {
    pub(crate) id: String,
    pub(crate) number: u64,
    /// Whether that comment is removed.
    pub(crate) removed: bool,
}

/// A removed comment's placeholder.
pub(crate) struct Removed {
    pub(crate) by: String,
    pub(crate) at: String,
    pub(crate) reason: String,
    /// Its text when removed, from the history, for the Restore dialog.
    pub(crate) text: Option<String>,
}

/// One comment as the tab shows it.
pub(crate) struct Shown {
    pub(crate) number: u64,
    pub(crate) id: String,
    pub(crate) author: Author,
    pub(crate) client: String,
    pub(crate) created: String,
    /// `(edited_at, edited_by)` after an edit.
    pub(crate) edited: Option<(String, String)>,
    pub(crate) reply: Option<ReplyLink>,
    /// The attention flag it resolved (JD-159 REQ-09), if it did.
    pub(crate) resolved: Option<String>,
    /// The request for approval it answered with feedback, and the file
    /// that asked when it is not the main one (JD-173 REQ-03).
    pub(crate) answered: Option<(String, Option<String>)>,
    /// The body rendered as documents are; empty for a removed comment, and
    /// for one that holds answers, which its card shows.
    pub(crate) html: String,
    pub(crate) removed: Option<Removed>,
    /// Whether the signed-in user wrote it, and so may edit it.
    pub(crate) mine: bool,
    /// Where the answers it holds stand (JD-179 REQ-08), when it does.
    pub(crate) card: Option<Card>,
}

impl Shown {
    /// When the answers it holds were accepted, while they are at the top.
    fn pinned(&self) -> Option<Timestamp> {
        self.card.as_ref()?.pinned
    }

    fn is_pinned(&self) -> bool {
        self.pinned().is_some()
    }

    /// Whether it holds answers of the signed-in user.
    fn is_own_set(&self) -> bool {
        self.mine && self.card.is_some()
    }

    /// Whether the signed-in user can revoke the answers it holds.
    fn revocable(&self, writes: bool) -> bool {
        writes && self.mine && self.card.as_ref().is_some_and(|card| card.revocable)
    }

    /// Whether revoked answers can be corrected: not once their file is gone.
    fn can_amend(&self) -> bool {
        self.card.as_ref().is_some_and(|card| card.gone.is_none())
    }

    fn revoke_label(&self) -> &'static str {
        if self.can_amend() {
            "Revoke and amend"
        } else {
            "Revoke"
        }
    }

    /// Whether an admin may remove it: always, but for answers that say
    /// something still (D-12).
    fn removable(&self) -> bool {
        self.card.as_ref().is_none_or(|card| card.removable)
    }
}

#[derive(Template)]
#[template(path = "comments.html")]
struct CommentsPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    document: &'a DocumentInfo,
    tab: CommentsTab,
    approvals_tab: Option<super::approvals::ApprovalsTab>,
    view_href: String,
    source_href: String,
    history_href: String,
    comments: Vec<Shown>,
    /// What the last action did, when the URL says.
    notice: Option<String>,
    /// The notice's class: `ok`, or `warn` for an attention flag that
    /// could not be removed.
    notice_kind: &'static str,
    /// Whether the session may write comments: a signed-in user's, with
    /// the `comment_only` role or above (JD-148 REQ-04).
    writes: bool,
    /// The comment page the New Comment button opens, when the session may
    /// write comments and the document takes them (not a single-file one
    /// from before 0.7.0).
    new_href: Option<String>,
    /// Whether it may remove and restore comments: the project's admins.
    manages: bool,
    needs_pele: bool,
    /// highlight.js's address when a comment has code for it.
    highlight: Option<&'static str>,
}

impl CommentsPage<'_> {
    /// The accepted answers, which stand above the other comments, the last
    /// one accepted first.
    fn pins(&self) -> Vec<&Shown> {
        let mut pins: Vec<&Shown> = self.comments.iter().filter(|c| c.is_pinned()).collect();
        pins.sort_by_key(|comment| std::cmp::Reverse((comment.pinned(), comment.number)));
        pins
    }
}

/// Every comment of live document `id`, oldest first.
fn all_comments(store: &Store, id: &str) -> Result<store::CommentPage, store::Error> {
    let mut request = CommentsRequest {
        document_id: id,
        since: 0,
        start: 1,
        limit: MAX_COMMENT_LIMIT,
    };
    let mut page = store.list_comments(&request)?;
    let mut next = page.next_start;
    while let Some(start) = next {
        request.start = start;
        let more = store.list_comments(&request)?;
        next = more.next_start;
        page.comments.extend(more.comments);
    }
    Ok(page)
}

/// `GET /admin/documents/{id}/comments`: the Comments tab.
pub(crate) fn list(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let page = all_comments(store, id).map_err(|e| refused(&e))?;
    let document = store
        .document_info(&page.document_id)
        .map_err(|e| refused(&e))?;
    let names = KeyNames::load(store, state.options.current_key_names)
        .map_err(|e| WebError::from_store(&e))?;
    let user = session.admin.user().map(|user| user.id.as_str());
    let removed: Vec<u64> = page
        .comments
        .iter()
        .filter(|c| c.content.is_none())
        .map(|c| c.row.number)
        .collect();
    let live = page.comments.len() - removed.len();
    let mut texts = removed_texts(store, &document.id, &removed);
    let mut needs_pele = false;
    let mut highlight = None;
    let resolver = StoreResolver::of(store, &document, &session.view);
    let mut cards = cards(store, &document.id, &names, &|markdown| {
        render_body(store, state, markdown, &resolver).html
    })?;
    let comments = page
        .comments
        .into_iter()
        .map(|comment| {
            let row = &comment.row;
            let card = cards.remove(&row.number);
            let (html, gone) = match &comment.content {
                Some(_) if card.is_some() => (String::new(), None),
                Some(text) => {
                    let rendered = render_body(store, state, text, &resolver);
                    needs_pele |= rendered.needs_pele;
                    highlight = highlight.or(super::document::highlight_src(&rendered));
                    (rendered.html, None)
                }
                None => (
                    String::new(),
                    Some(removed_of(texts.remove(&row.number), &comment.id, row)),
                ),
            };
            Shown {
                number: row.number,
                author: names.author(&row.author, row.author_key.as_deref()),
                client: row.client.clone(),
                created: row.created_at.clone(),
                edited: row.edited_at.clone().zip(row.edited_by.clone()),
                reply: reply_link(row.reply_to, comment.reply_to.clone(), &removed),
                resolved: comment.resolved_attention,
                answered: comment
                    .answered_request
                    .map(|request| (request, comment.answered_file)),
                html,
                removed: gone,
                mine: gone_or_mine(row, user),
                card,
                id: comment.id,
            }
        })
        .collect();
    let writes = user.is_some()
        && session
            .roles
            .allows(&document.project, crate::store::Capability::Comment);
    let view = CommentsPage {
        title: &document.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, "").draft_done(
            saved_draft(store, request, session, &document),
            request.query("sent"),
        ),
        tab: CommentsTab {
            href: tab_href(&document.id),
            live,
        },
        approvals_tab: super::approvals::tab(store, &document.id),
        view_href: href(&document.id, None, None, false),
        source_href: href(&document.id, None, None, true),
        history_href: format!("/admin/documents/{}/history", document.id),
        comments,
        notice: notice(request, &document.id),
        notice_kind: notice_kind(request),
        writes,
        new_href: (writes && document.multifile).then(|| format!("{}/new", tab_href(&document.id))),
        manages: session
            .roles
            .allows(&document.project, crate::store::Capability::ManageProject),
        needs_pele,
        highlight,
        document: &document,
    };
    let response = render(StatusCode::OK, &view);
    Ok(if needs_pele {
        with_pele_policy(response, state)
    } else {
        response
    })
}

/// The link to comment `number`, named `id`, that a comment replies to.
fn reply_link(number: Option<u64>, id: Option<String>, removed: &[u64]) -> Option<ReplyLink> {
    number.zip(id).map(|(number, id)| ReplyLink {
        id,
        number,
        removed: removed.contains(&number),
    })
}

/// Whether `user` wrote the live comment `row`.
fn gone_or_mine(row: &CommentRow, user: Option<&str>) -> bool {
    row.removed_at.is_none() && user.is_some() && row.author_user.as_deref() == user
}

/// The texts of the removed comments `removed` of document `id`, read
/// from the history in one pass (JD-137 AMD01-REQ-05); none read when
/// there are none, and none at all when the history cannot be read.
fn removed_texts(
    store: &Store,
    id: &str,
    removed: &[u64],
) -> BTreeMap<u64, Result<String, store::Error>> {
    if removed.is_empty() {
        return BTreeMap::new();
    }
    store.removed_comment_texts(id).unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the removed comments of {id} from the history");
        BTreeMap::new()
    })
}

/// The placeholder of removed comment `id`, with `file`, its text when
/// removed, as the history gave it.
fn removed_of(file: Option<Result<String, store::Error>>, id: &str, row: &CommentRow) -> Removed {
    let text = match file {
        Some(Ok(file)) => front_matter::parse(&file)
            .map(|parsed| parsed.body.to_owned())
            .ok(),
        Some(Err(error)) => {
            tracing::warn!(%error, "cannot read removed comment {id} from the history");
            None
        }
        None => None,
    };
    Removed {
        by: row.removed_by.clone().unwrap_or_default(),
        at: row.removed_at.clone().unwrap_or_default(),
        reason: row.removed_reason.clone().unwrap_or_default(),
        text,
    }
}

/// The draft a comment added or edited is done with (JD-141 AMD01-D-02):
/// the comment page's, a reply's with its `reply_to`.
fn saved_draft(
    store: &Store,
    request: &WebRequest,
    session: &Session,
    document: &DocumentInfo,
) -> Option<String> {
    let number: u64 = request.query("comment")?.parse().ok()?;
    let tab = tab_href(&document.id);
    match request.query("done")? {
        "added" => {
            let row = comment_row(store, document, number).ok()?;
            let variant = row
                .reply_to
                .map(|to| format!("?reply_to={}-{to}", document.id))
                .unwrap_or_default();
            Some(super::editing::draft_key(session, &tab, &variant))
        }
        "edited" => Some(super::editing::draft_key(
            session,
            &format!("{tab}/{number}"),
            "",
        )),
        "resolved" | "attention-kept" => Some(super::attention::draft(session, &document.id)),
        "feedback" | "feedback-kept" => {
            let file = listed(store, document, number).ok()??.answered_file;
            Some(super::approvals::feedback_draft(
                session,
                &document.id,
                file.as_deref(),
            ))
        }
        _ => None,
    }
}

/// The notice for `?done=<action>&comment=<n>`.
fn notice(request: &WebRequest, id: &str) -> Option<String> {
    let number: u64 = request.query("comment")?.parse().ok()?;
    let done = match request.query("done")? {
        "added" => "added",
        "edited" => "edited",
        "removed" => "removed",
        "restored" => "restored",
        "revoked" => "revoked",
        "resolved" => {
            return Some(format!("Attention resolved with comment {id}-{number}."));
        }
        "attention-kept" => {
            return Some(format!(
                "Comment {id}-{number} added, but the attention flag could not be removed: {id} still has it. The server's log says why."
            ));
        }
        "feedback" => {
            return Some(format!(
                "Feedback sent as comment {id}-{number}. It approved nothing."
            ));
        }
        "feedback-kept" => {
            return Some(format!(
                "Comment {id}-{number} added, but the request could not be taken off: {id} still asks. The server's log says why."
            ));
        }
        _ => return None,
    };
    Some(format!("Comment {id}-{number} {done}."))
}

/// The notice's class.
fn notice_kind(request: &WebRequest) -> &'static str {
    match request.query("done") {
        Some("attention-kept" | "feedback-kept") => "warn",
        _ => "ok",
    }
}

/// The comment page, to add a comment or a reply, or to edit one.
#[derive(Template)]
#[template(path = "comment_form.html")]
struct CommentForm<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    document: &'a DocumentInfo,
    heading: String,
    action: String,
    /// The comment being answered, when replying.
    reply: Option<ReplyTarget>,
    /// The hash of the comment being edited as shown (hex), so a stale edit
    /// is refused.
    shown: Option<String>,
    /// The attention flag being resolved, when resolving one.
    resolving: Option<Resolving>,
    /// The comment's editor (JD-141 REQ-06), with its text.
    editor: Editor<'a>,
    error: Option<String>,
    submit: &'static str,
    back_href: String,
    /// The largest request body the server reads, which the page checks
    /// before it sends the form (JD-137 AMD01-REQ-04).
    max_bytes: usize,
}

impl CommentForm<'_> {
    /// Whether the page has its form.
    fn has_form(&self) -> bool {
        self.resolving.as_ref().is_none_or(|target| target.form)
    }

    /// Whether the form can be sent: not to resolve a flag that is gone.
    fn sendable(&self) -> bool {
        self.resolving
            .as_ref()
            .is_none_or(|target| target.flag.is_some())
    }

    /// The flag being resolved, sent back as the page showed it.
    fn flag(&self) -> Option<&str> {
        self.resolving.as_ref()?.flag.as_deref()
    }
}

/// The comment a reply answers, on the comment page.
pub(crate) struct ReplyTarget {
    pub(crate) id: String,
    pub(crate) number: u64,
    pub(crate) author: String,
}

/// The attention flag a comment resolves (JD-159 REQ-09).
pub(crate) struct Resolving {
    /// Its text now; `None` when it is gone, and then nothing can be sent.
    pub(crate) flag: Option<String>,
    /// Whether the page has the form: not when it opened without a flag.
    pub(crate) form: bool,
}

/// What a comment page shows besides its text.
pub(crate) struct FormParts {
    pub(crate) heading: String,
    pub(crate) action: String,
    pub(crate) reply: Option<ReplyTarget>,
    pub(crate) shown: Option<String>,
    /// The attention flag it resolves; `None` for an ordinary comment.
    pub(crate) resolving: Option<Resolving>,
    pub(crate) submit: &'static str,
}

pub(crate) fn form_page(
    session: &Session,
    document: &DocumentInfo,
    parts: FormParts,
    content: &str,
    error: Option<String>,
    status: StatusCode,
) -> Response {
    let variant = parts
        .reply
        .as_ref()
        .map(|target| format!("?reply_to={}", target.id))
        .unwrap_or_default();
    let editor = Editor::new(
        "comment-text",
        "Comment",
        content,
        &document.project,
        super::editing::draft_key(session, &parts.action, &variant),
    )
    .of_document(&document.id)
    .rows(10)
    .based_on(parts.shown.clone().unwrap_or_default())
    .refused(error.is_some());
    let page = CommentForm {
        title: &document.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        heading: parts.heading,
        action: parts.action,
        reply: parts.reply,
        shown: parts.shown,
        editor,
        error,
        submit: parts.submit,
        // Resolving starts from the document, and Cancel goes back to it.
        back_href: if parts.resolving.is_some() {
            href(&document.id, None, None, false)
        } else {
            tab_href(&document.id)
        },
        resolving: parts.resolving,
        max_bytes: crate::mcp::BODY_LIMIT,
        document,
    };
    render(status, &page)
}

/// The live, multi-file document `id`, which can take comments.
pub(crate) fn commentable(store: &Store, id: &str) -> Result<DocumentInfo, WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    if !document.multifile {
        return Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!(
                "{} is a single-file document from before 0.7.0, which cannot take comments: convert it first",
                document.id
            ),
        ));
    }
    Ok(document)
}

/// The comment row numbered `number` of `document`.
fn comment_row(
    store: &Store,
    document: &DocumentInfo,
    number: u64,
) -> Result<CommentRow, WebError> {
    store
        .comments_of(&document.id)
        .map_err(|e| WebError::from_store(&e))?
        .into_iter()
        .find(|row| row.number == number)
        .ok_or_else(|| {
            WebError::from_store(&store::Error::CommentNotFound(format!(
                "{}-{number}",
                document.id
            )))
        })
}

/// Comment `number` of `document` as the tab lists it, with its text.
fn listed(
    store: &Store,
    document: &DocumentInfo,
    number: u64,
) -> Result<Option<store::ListedComment>, WebError> {
    let page = store
        .list_comments(&CommentsRequest {
            document_id: &document.id,
            since: number.saturating_sub(1),
            start: 1,
            limit: 1,
        })
        .map_err(|e| WebError::from_store(&e))?;
    Ok(page.comments.into_iter().next())
}

/// The parts of the page that adds a comment, or a reply to `reply`.
fn new_parts(
    store: &Store,
    document: &DocumentInfo,
    reply: Option<&str>,
) -> Result<FormParts, WebError> {
    let reply = match reply {
        None => None,
        Some(text) => {
            let target: store::CommentId =
                text.trim().parse().map_err(|e: store::InvalidCommentId| {
                    WebError::from_store(&store::Error::invalid("reply_to", e.to_string()))
                })?;
            if target.document().to_string() != document.id {
                return Err(WebError::from_store(&store::Error::invalid(
                    "reply_to",
                    format!(
                        "{target} is a comment of another document, not {}",
                        document.id
                    ),
                )));
            }
            let row = comment_row(store, document, target.number())?;
            Some(ReplyTarget {
                id: target.to_string(),
                number: row.number,
                author: row.author,
            })
        }
    };
    Ok(FormParts {
        heading: match &reply {
            Some(target) => format!("Reply to {}", target.id),
            None => format!("Comment on {}", document.id),
        },
        action: tab_href(&document.id),
        reply,
        shown: None,
        resolving: None,
        submit: "Post comment",
    })
}

/// `GET /admin/documents/{id}/comments/new[?reply_to=<comment>]`: the
/// comment page, for a signed-in user.
pub(crate) fn new_page(
    store: &Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let document = commentable(store, id)?;
    let reply = request.query("reply_to").filter(|r| !r.trim().is_empty());
    let parts = new_parts(store, &document, reply)?;
    Ok(form_page(
        session,
        &document,
        parts,
        "",
        None,
        StatusCode::OK,
    ))
}

/// The text a comment form sent, with the browser's line ends made `\n`.
pub(crate) fn sent_text(request: &WebRequest) -> String {
    request.form("content").unwrap_or("").replace("\r\n", "\n")
}

/// `POST /admin/documents/{id}/comments` with `content` and an optional
/// `reply_to`: adds the comment as the signed-in user, then shows it on
/// the tab. A refusal shows the comment page again with the text kept.
pub(crate) fn add(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let document = commentable(store, id)?;
    let content = sent_text(request);
    let reply = request.form("reply_to").filter(|r| !r.trim().is_empty());
    let added = store.add_comment(
        &actor(session).with_user(&user.id),
        &NewComment {
            document_id: &document.id,
            content: &content,
            reply_to: reply,
        },
    );
    match added {
        Ok(added) => Ok(redirect(&shown_at(
            &added.document_id,
            "added",
            added.number,
            super::editing::send_id(request.form("draft_sent")),
        ))),
        Err(error) => {
            let refusal = WebError::from_store(&error);
            let parts = new_parts(store, &document, reply).unwrap_or(FormParts {
                heading: format!("Comment on {}", document.id),
                action: tab_href(&document.id),
                reply: None,
                shown: None,
                resolving: None,
                submit: "Post comment",
            });
            let page = form_page(
                session,
                &document,
                parts,
                &content,
                Some(refusal.message.clone()),
                refusal.status,
            );
            Err(refusal.with_page(page))
        }
    }
}

/// The tab at comment `number`, saying what was `done`.
pub(crate) fn shown_at(id: &str, done: &str, number: u64, sent: Option<&str>) -> String {
    let number = number.to_string();
    format!(
        "{}#c{number}",
        link(
            &tab_href(id),
            &[
                ("done", Some(done)),
                ("comment", Some(&number)),
                ("sent", sent),
            ]
        )
    )
}

/// The edit page's parts for comment `row` of `document`, refusing a
/// removed comment and anyone but its author.
fn edit_parts(
    store: &Store,
    session: &Session,
    document: &DocumentInfo,
    row: &CommentRow,
) -> Result<FormParts, WebError> {
    if row.removed_at.is_some() {
        return Err(WebError::from_store(&store::Error::CommentRemoved(
            format!("{}-{}", document.id, row.number),
        )));
    }
    author_parts(store, session, document, row)
}

/// The edit page's parts for comment `row` of `document`, refusing anyone
/// but its author; a removed comment's author still gets them, so a
/// refused edit keeps its draft (JD-137 AMD01-REQ-03). A comment that holds
/// answers has no edit page (JD-179 D-12).
fn author_parts(
    store: &Store,
    session: &Session,
    document: &DocumentInfo,
    row: &CommentRow,
) -> Result<FormParts, WebError> {
    let id = format!("{}-{}", document.id, row.number);
    let user = session.admin.user().map(|user| user.id.as_str());
    if row.author_user.is_none() || row.author_user.as_deref() != user {
        return Err(WebError::from_store(&store::Error::CommentDenied(format!(
            "only its author can edit comment {id}"
        ))));
    }
    store
        .check_no_answers(&id, row)
        .map_err(|e| refused_with_link(&e, &tab_href(&document.id), "Back to the comments"))?;
    Ok(FormParts {
        heading: format!("Edit comment {id}"),
        action: format!("{}/{}", tab_href(&document.id), row.number),
        reply: None,
        shown: Some(crate::auth::hex(&row.content_sha256)),
        resolving: None,
        submit: "Save comment",
    })
}

/// `GET /admin/documents/{id}/comments/{n}/edit`: the edit page, for the
/// comment's author.
pub(crate) fn edit_page(
    store: &Store,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<Response, WebError> {
    session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    let row = comment_row(store, &document, number)?;
    let parts = edit_parts(store, session, &document, &row)?;
    let text = listed(store, &document, number)?
        .and_then(|comment| comment.content)
        .unwrap_or_default();
    Ok(form_page(
        session,
        &document,
        parts,
        &text,
        None,
        StatusCode::OK,
    ))
}

/// `POST /admin/documents/{id}/comments/{n}` with `content` and `shown`
/// (the hash the edit page was shown): the author's edit. A comment that
/// changed since is refused (`409 conflict`), and a refusal shows the
/// edit page again with the text kept.
pub(crate) fn edit(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<Response, WebError> {
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    let content = sent_text(request);
    let comment_id = format!("{}-{number}", document.id);
    let row = comment_row(store, &document, number)?;
    // Anyone but the author gets the bare refusal; the author's refusals
    // below show the edit page again with the draft.
    let mut parts = author_parts(store, session, &document, &row)?;
    let shown = request.form("shown").unwrap_or("");
    let edited = if row.removed_at.is_none() && crate::auth::hex(&row.content_sha256) != shown {
        Err(WebError::new(
            StatusCode::CONFLICT,
            "conflict",
            format!(
                "comment {comment_id} changed since you opened it; open it again and reapply your change"
            ),
        ))
    } else {
        store
            .edit_comment(&actor(session).with_user(&user.id), &comment_id, &content)
            .map_err(|e| WebError::from_store(&e))
    };
    match edited {
        Ok(_) => Ok(redirect(&shown_at(
            &document.id,
            "edited",
            number,
            super::editing::send_id(request.form("draft_sent")),
        ))),
        Err(refusal) => {
            parts.shown = Some(shown.to_owned());
            let page = form_page(
                session,
                &document,
                parts,
                &content,
                Some(refusal.message.clone()),
                refusal.status,
            );
            Err(refusal.with_page(page))
        }
    }
}

/// `POST /admin/documents/{id}/comments/{n}/remove` with a `reason`: an
/// administrator's removal, from any web session (Q-39).
pub(crate) fn remove(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<Response, WebError> {
    let reason = request.form("reason").unwrap_or("");
    let removed = store
        .remove_comment(&actor(session), &format!("{id}-{number}"), reason)
        .map_err(|e| refused_with_link(&e, &tab_href(id), "Back to the comments"))?;
    Ok(redirect(&shown_at(
        &removed.document_id,
        "removed",
        number,
        None,
    )))
}

/// `POST /admin/documents/{id}/comments/{n}/restore`: an administrator's
/// restore of a removed comment.
pub(crate) fn restore(
    store: &mut Store,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<Response, WebError> {
    let restored = store
        .restore_comment(&actor(session), &format!("{id}-{number}"))
        .map_err(|e| refused_with_link(&e, &tab_href(id), "Back to the comments"))?;
    Ok(redirect(&shown_at(
        &restored.document_id,
        "restored",
        number,
        None,
    )))
}
