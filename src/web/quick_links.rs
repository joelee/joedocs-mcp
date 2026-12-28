//! Quick links (`((JD-88))`) on a page: what one opens and how it reads
//! (JD-138 D-02, D-12 to D-14; JD-164 D-18, D-21).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use super::markdown::{ApprovalRecord, CommentState, QuickDocument, Resolver};
use crate::document::headings::slug;
use crate::document::keys::KeyList;
use crate::document::links::{QuickLink, QuickTarget};
use crate::store::{FileMatch, LinkFiles};

/// A document's ID and a revision (`None`: the latest).
type FilesAt = (String, Option<u64>);

/// Resolves the quick links of one text, looking each thing up once.
pub(super) struct QuickLinks<'r> {
    resolver: &'r dyn Resolver,
    /// The documents links named.
    documents: RefCell<HashMap<String, QuickDocument>>,
    /// Each document's files at a revision (`None`: the latest; JD-138
    /// D-12).
    files: RefCell<HashMap<FilesAt, Rc<LinkFiles>>>,
    /// Each project's key list, by project key, read only for a short form
    /// (JD-138 AMD01-REQ-02).
    key_lists: RefCell<HashMap<String, Option<Arc<KeyList>>>>,
}

/// A quick link to show.
pub(super) struct Shown {
    /// Its address.
    pub(super) href: String,
    /// Its label.
    pub(super) label: String,
    /// The sub-file it names.
    pub(super) file: Option<String>,
    /// The text of the heading it names; as written when there is none, or
    /// outside the reader's project set.
    pub(super) heading: Option<String>,
    /// Whether the document is in the reader's project set. Outside it,
    /// only `label` and `href` may be shown (JD-164 D-21).
    pub(super) inside: bool,
    /// Why the heading it names cannot open: the link then opens the
    /// document or file.
    pub(super) missing: Option<String>,
}

/// What a quick link names.
struct Found {
    /// Its page's address, without the heading.
    page: String,
    /// The document, the file, the comment or the approval, for the label.
    label: String,
    /// The sub-file.
    file: Option<String>,
    /// The heading.
    heading: Option<FoundHeading>,
    /// Whether the document is in the reader's project set.
    inside: bool,
}

/// What a quick link's `#heading` names.
enum FoundHeading {
    /// A heading: its `id` on the page, and its text.
    At { id: String, text: String },
    /// None of that name.
    Missing,
}

impl Found {
    /// The address of the page, at the heading if it has one.
    fn address(&self) -> String {
        match &self.heading {
            Some(FoundHeading::At { id, .. }) => format!("{}#{id}", self.page),
            _ => self.page.clone(),
        }
    }
}

impl<'r> QuickLinks<'r> {
    pub(super) fn new(resolver: &'r dyn Resolver) -> Self {
        Self {
            resolver,
            documents: RefCell::default(),
            files: RefCell::default(),
            key_lists: RefCell::default(),
        }
    }

    /// What `link` opens, for a `Location` header (characters outside ASCII
    /// are escaped).
    ///
    /// # Errors
    ///
    /// Returns why it names nothing.
    pub(super) fn address(&self, link: &QuickLink) -> Result<String, String> {
        let mut out = String::new();
        for c in self.find(link)?.address().chars() {
            if c.is_ascii() {
                out.push(c);
            } else {
                for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                    let _ = write!(out, "%{byte:02X}");
                }
            }
        }
        Ok(out)
    }

    /// `link`, written as `written`, as the page shows it.
    ///
    /// # Errors
    ///
    /// Returns why it names nothing, for the reader.
    pub(super) fn show(&self, link: &QuickLink, written: &str) -> Result<Shown, String> {
        let found = self.find(link)?;
        let named = as_written(link);
        // Its heading as it is now, or as written when it has none.
        let mut label = if found.inside {
            found.label.clone()
        } else {
            named.clone()
        };
        let mut missing = None;
        let mut heading_text = None;
        if let (Some(name), Some(heading)) = (&link.heading, &found.heading) {
            let text = match heading {
                FoundHeading::At { text, .. } if found.inside => text,
                FoundHeading::At { .. } => name,
                FoundHeading::Missing => {
                    let file = match &link.target {
                        QuickTarget::File { path, .. } if !found.inside => Some(path),
                        _ => found.file.as_ref(),
                    };
                    let of = file.map_or_else(String::new, |file| format!("{file} of "));
                    missing = Some(format!("{of}{} has no heading {name}", link.id));
                    name
                }
            };
            label = format!("{label} › {text}");
            heading_text = Some(text.clone());
        }
        let href = if found.inside || says_no_more(link, &found) {
            found.address()
        } else {
            let mut href = format!("/admin/documents/{}?open=", link.id);
            href.extend(form_urlencoded::byte_serialize(
                after_id(&link.id, written).as_bytes(),
            ));
            href
        };
        Ok(Shown {
            href,
            label,
            file: found.file,
            heading: heading_text,
            inside: found.inside,
            missing,
        })
    }

    /// What `link` names, or why it names nothing.
    fn find(&self, link: &QuickLink) -> Result<Found, String> {
        let mut found = self.target(link)?;
        let Some(written) = &link.heading else {
            return Ok(found);
        };
        // At an older revision the heading is not looked up, since that
        // means reading the history: its address is made from the text
        // (JD-164 D-18).
        let older = matches!(
            link.target,
            QuickTarget::Revision(_)
                | QuickTarget::File {
                    revision: Some(_),
                    ..
                }
        );
        found.heading = Some(if older {
            FoundHeading::At {
                id: format!("h-{}", slug(written)),
                text: written.clone(),
            }
        } else {
            let headings = self.resolver.headings(&link.id, found.file.as_deref());
            headings
                .find(written)
                .map_or(FoundHeading::Missing, |heading| FoundHeading::At {
                    id: heading.id.clone(),
                    text: heading.label(),
                })
        });
        Ok(found)
    }

    /// What `link` names, its heading left aside, or why it names nothing.
    fn target(&self, link: &QuickLink) -> Result<Found, String> {
        let id = &link.id;
        let (title, latest, inside) = match self.document(id) {
            QuickDocument::Live {
                title,
                revision,
                inside,
            } => (title, revision, inside),
            QuickDocument::Archived => return Err(format!("{id} is archived")),
            QuickDocument::Missing => return Err(format!("No document {id}")),
        };
        let page = format!("/admin/documents/{id}");
        let main = |page, label| Found {
            page,
            label,
            file: None,
            heading: None,
            inside,
        };
        let at_revision = |n: u64| -> Result<Found, String> {
            if n == 0 || n > latest {
                return Err(format!("{id} has no revision {n}"));
            }
            Ok(main(
                format!("{page}?version={n}"),
                format!("{id} r{n}: {title}"),
            ))
        };
        match &link.target {
            QuickTarget::Document => Ok(main(page.clone(), format!("{id}: {title}"))),
            QuickTarget::Revision(n) => at_revision(*n),
            QuickTarget::Comment(n) => {
                let what = match self.resolver.comment(id, *n) {
                    CommentState::Live => "comment",
                    CommentState::Removed => "removed comment",
                    CommentState::Missing => return Err(format!("{id} has no comment {n}")),
                };
                Ok(main(
                    format!("{page}/comments#c{n}"),
                    format!("{id}-{n}: {what} on {title}"),
                ))
            }
            QuickTarget::Approval(n) => {
                let label = match self.resolver.approval(id, *n) {
                    Some(ApprovalRecord::Approval { file, withdrawn }) => {
                        let what = if withdrawn { "withdrawn " } else { "" };
                        let file = file.map_or_else(String::new, |file| format!(" › {file}"));
                        format!("{what}approval of {title}{file}")
                    }
                    Some(ApprovalRecord::Withdrawal { of }) => {
                        format!("withdrawal of {id}-A{of}, {title}")
                    }
                    None => return Err(format!("{id} has no approval A{n}")),
                };
                Ok(main(
                    format!("{page}/approvals#a{n}"),
                    format!("{id}-A{n}: {label}"),
                ))
            }
            QuickTarget::File { revision, path } => {
                if let Some(n) = revision {
                    at_revision(*n)?;
                }
                let files = self.files(id, *revision);
                if path.eq_ignore_ascii_case(&files.main) {
                    return match revision {
                        Some(n) => at_revision(*n),
                        None => Ok(main(page.clone(), format!("{id}: {title}"))),
                    };
                }
                let file = self.file(id, *revision, path, &files, inside)?;
                let mut page = format!("{page}?file=");
                page.extend(form_urlencoded::byte_serialize(file.as_bytes()));
                let shown = match revision {
                    Some(n) => {
                        page.push_str("&version=");
                        page.push_str(&n.to_string());
                        format!("{id} r{n}")
                    }
                    None => id.clone(),
                };
                // The file's first heading as it is now, else its path
                // (D-13).
                let label = files
                    .headings
                    .get(&file.to_lowercase())
                    .map_or(file.as_str(), String::as_str);
                Ok(Found {
                    label: format!("{shown} › {label}"),
                    file: Some(file),
                    ..main(page, String::new())
                })
            }
        }
    }

    /// The file `path` names among `files`, those of `id` at `revision`:
    /// the exact path, then a short form, then another case (D-12). Why it
    /// names none tells the other files' names only `inside` the project
    /// set.
    fn file(
        &self,
        id: &str,
        revision: Option<u64>,
        path: &str,
        files: &LinkFiles,
        inside: bool,
    ) -> Result<String, String> {
        match files.find(path, || self.key_list(id)) {
            FileMatch::Found(file) => Ok(file.to_owned()),
            FileMatch::Ambiguous(named) => {
                let mut reason = format!("{path} matches {} files of {id}", named.len());
                if inside {
                    reason.push_str(": ");
                    reason.push_str(&named.join(", "));
                }
                Err(reason)
            }
            FileMatch::Missing => Err(match revision {
                Some(n) => format!("{id} had no file {path} at revision {n}"),
                None if files.archived.iter().any(|a| a.eq_ignore_ascii_case(path)) => {
                    format!("{path} of {id} is archived")
                }
                None => format!("{id} has no file {path}"),
            }),
        }
    }

    /// The document `id`, looked up once.
    fn document(&self, id: &str) -> QuickDocument {
        if let Some(known) = self.documents.borrow().get(id) {
            return known.clone();
        }
        let found = self.resolver.quick_document(id);
        self.documents
            .borrow_mut()
            .insert(id.to_owned(), found.clone());
        found
    }

    /// The key list of `id`'s project, read once per project.
    fn key_list(&self, id: &str) -> Option<Arc<KeyList>> {
        let project = id.split_once('-').map_or(id, |(key, _)| key);
        if let Some(known) = self.key_lists.borrow().get(project) {
            return known.clone();
        }
        let list = self.resolver.key_list(id);
        self.key_lists
            .borrow_mut()
            .insert(project.to_owned(), list.clone());
        list
    }

    /// The files of `id` at `revision`, read once.
    fn files(&self, id: &str, revision: Option<u64>) -> Rc<LinkFiles> {
        let key = (id.to_owned(), revision);
        if let Some(known) = self.files.borrow().get(&key) {
            return Rc::clone(known);
        }
        let files = Rc::new(self.resolver.files(id, revision));
        self.files.borrow_mut().insert(key, Rc::clone(&files));
        files
    }
}

/// What `link`'s author wrote, its heading left aside, for a document
/// outside the reader's project set (JD-164 D-21).
fn as_written(link: &QuickLink) -> String {
    let at = id_at(link);
    match &link.target {
        QuickTarget::File { path, .. } => format!("{at} › {path}"),
        _ => at,
    }
}

/// The document, revision, comment or approval `link` names: `JD-137`,
/// `JD-137 r61`, `JD-137-4`, `JD-137-A3`.
pub(super) fn id_at(link: &QuickLink) -> String {
    let id = &link.id;
    match &link.target {
        QuickTarget::Document | QuickTarget::File { revision: None, .. } => id.clone(),
        QuickTarget::Revision(n)
        | QuickTarget::File {
            revision: Some(n), ..
        } => format!("{id} r{n}"),
        QuickTarget::Comment(n) => format!("{id}-{n}"),
        QuickTarget::Approval(n) => format!("{id}-A{n}"),
    }
}

/// Whether `found`'s address holds only what `link`'s author wrote: not a
/// file's name for its short form, nor a heading's text for its ID.
fn says_no_more(link: &QuickLink, found: &Found) -> bool {
    let file = match (&link.target, &found.file) {
        (QuickTarget::File { path, .. }, Some(file)) => file.eq_ignore_ascii_case(path),
        _ => true,
    };
    let heading = match (&link.heading, &found.heading) {
        (Some(written), Some(FoundHeading::At { id, .. })) => {
            id.strip_prefix("h-") == Some(slug(written).as_str())
        }
        _ => true,
    };
    file && heading
}

/// What follows the ID in a quick link, as written: `/AMD01#AMD01-03`.
fn after_id<'w>(id: &str, written: &'w str) -> &'w str {
    written
        .strip_prefix("((")
        .and_then(|rest| rest.strip_prefix(id))
        .and_then(|rest| rest.strip_suffix("))"))
        .unwrap_or_default()
}
