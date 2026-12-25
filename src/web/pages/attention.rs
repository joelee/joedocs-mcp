//! Resolving a document's `attention` flag with a comment (JD-159 REQ-09):
//! a page of its own, made from the comment page (D-20), for whoever may
//! change the document's status, on every type (D-06). It approves
//! nothing (D-07).

use axum::http::StatusCode;
use axum::response::Response;

use super::super::{Session, WebError, WebRequest, redirect};
use super::actor;
use super::comments::{self, FormParts, Resolving};
use super::document::refused;
use super::editing::{draft_key, may_in_any_set, send_id};
use crate::store::{self, AttentionShown, Capability, DocumentInfo, Store};

/// The page's address, and its form's.
pub(crate) fn page_href(id: &str) -> String {
    format!("/admin/documents/{id}/resolve-attention")
}

/// The key of the page's draft: its own, not the comment page's.
pub(crate) fn draft(session: &Session, id: &str) -> String {
    draft_key(session, &page_href(id), "")
}

/// Whether `session` may resolve a flag on `document`: whoever may change
/// its status, in their project set or not (D-06, AMD03-D-05). The document
/// page's menu and notice ask here too.
pub(crate) fn may_resolve(session: &Session, document: &DocumentInfo) -> Result<(), WebError> {
    may_in_any_set(session, &document.project, Capability::Write)
}

/// The live document `id` whose flag `session` may resolve.
fn resolvable(store: &Store, session: &Session, id: &str) -> Result<DocumentInfo, WebError> {
    let document = comments::commentable(store, id)?;
    may_resolve(session, &document)?;
    Ok(document)
}

/// The document's flag as it is now.
fn flag(store: &Store, id: &str) -> Result<Option<String>, WebError> {
    store.attention_text(id).map_err(|e| refused(&e))
}

/// The page for `document`, whose flag is `flag` now.
fn parts(document: &DocumentInfo, flag: Option<String>, form: bool) -> FormParts {
    FormParts {
        heading: format!("Resolve attention on {}", document.id),
        action: page_href(&document.id),
        reply: None,
        shown: None,
        resolving: Some(Resolving { flag, form }),
        submit: "Resolve attention",
    }
}

/// `GET /admin/documents/{id}/resolve-attention`: the flag and the
/// comment's editor, or, without a flag, a line that says so.
pub(crate) fn open(store: &Store, session: &Session, id: &str) -> Result<Response, WebError> {
    let document = resolvable(store, session, id)?;
    let flag = flag(store, &document.id)?;
    let form = flag.is_some();
    Ok(comments::form_page(
        session,
        &document,
        parts(&document, flag, form),
        "",
        None,
        StatusCode::OK,
    ))
}

/// `POST /admin/documents/{id}/resolve-attention` with `content` and
/// `attention`, the flag as the page showed it: adds the comment, removes
/// the flag and shows the comment on the tab. A refusal shows the page
/// again with the text kept and the flag as it is now.
pub(crate) fn resolve(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let document = resolvable(store, session, id)?;
    let content = comments::sent_text(request);
    let sent = request.form("attention").unwrap_or("");
    // A form changes a value's line ends: compare without them, and give
    // the store the flag as it is written.
    let ends = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n");
    let shown = flag(store, &document.id)?
        .filter(|now| ends(now) == ends(sent))
        .unwrap_or_else(|| sent.to_owned());
    let resolved = store.resolve_attention(
        &actor(session).with_user(&user.id),
        &AttentionShown {
            document_id: &document.id,
            text: &shown,
        },
        &content,
    );
    match resolved {
        Ok(done) => {
            let what = match done.cleared {
                Ok(_) => "resolved",
                Err(error) => {
                    tracing::error!(
                        %error,
                        "comment {} was added, but the attention flag of {} was not removed",
                        done.comment.comment_id,
                        document.id
                    );
                    "attention-kept"
                }
            };
            Ok(redirect(&comments::shown_at(
                &document.id,
                what,
                done.comment.number,
                send_id(request.form("draft_sent")),
            )))
        }
        Err(error) => {
            let refusal = WebError::from_store(&error);
            let now = if let store::Error::AttentionChanged { now, .. } = error {
                now
            } else {
                Some(shown)
            };
            let page = comments::form_page(
                session,
                &document,
                parts(&document, now, true),
                &content,
                Some(refusal.message.clone()),
                refusal.status,
            );
            Err(refusal.with_page(page))
        }
    }
}
