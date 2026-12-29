//! Quick links in a search (JD-164 D-14): what one names, and the files
//! and comments that link to it, by the link map's rules.

use super::linked::Edge;
use super::{Error, FileMatch, Store};
use crate::db::{self, LinkFilter};
use crate::document::links::{QuickLink, QuickTarget};
use crate::search::Query;

/// What a quick link in a search names: the first one to find or, when the
/// query only leaves some out, the first of those (JD-164 D-14).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkTarget {
    /// The document's ID.
    pub document_id: String,
    /// The document's title, when the link names something.
    pub title: Option<String>,
    /// The sub-file; as written when there is none.
    pub file: Option<String>,
    /// The revision named.
    pub revision: Option<u64>,
    /// The comment, as `JD-89-12`.
    pub comment: Option<String>,
    /// The approval record, as `JD-89-A3` (JD-173 AMD01-REQ-12).
    pub approval: Option<String>,
    /// Why the link names nothing; `None` when it names something.
    pub missing: Option<String>,
}

/// The documents a link's ID may name, for one caller.
enum Named {
    /// A live document: its title and latest revision.
    Live(String, u64),
    /// Its document is archived.
    Archived,
    /// None, or one the caller may not see.
    None,
}

/// The files and comments a search is narrowed to by its quick links.
#[derive(Debug, Default)]
pub(super) struct LinkFilters {
    /// For the files: `JD-1` for a main file, `JD-1/<path>` for another.
    pub(super) files: Vec<LinkFilter>,
    /// For the comments: `JD-1-2`.
    pub(super) comments: Vec<LinkFilter>,
}

impl Store {
    /// What the first quick link of `query` names, for a caller who sees
    /// the projects `visible` (`None`: every one).
    pub(super) fn search_target(
        &self,
        query: &Query,
        visible: Option<&[String]>,
    ) -> Result<Option<LinkTarget>, Error> {
        query
            .links()
            .iter()
            .chain(query.excluded_links())
            .next()
            .map(|link| self.link_target(link, visible))
            .transpose()
    }

    /// What `link` names, for a caller who sees the projects `visible`
    /// (`None`: every one). Its heading is not looked at.
    fn link_target(
        &self,
        link: &QuickLink,
        visible: Option<&[String]>,
    ) -> Result<LinkTarget, Error> {
        let id = &link.id;
        let mut target = LinkTarget {
            document_id: id.clone(),
            ..LinkTarget::default()
        };
        match &link.target {
            QuickTarget::Document => {}
            QuickTarget::Revision(n) => target.revision = Some(*n),
            QuickTarget::Comment(n) => target.comment = Some(format!("{id}-{n}")),
            QuickTarget::Approval(n) => target.approval = Some(format!("{id}-A{n}")),
            QuickTarget::File { revision, path } => {
                target.revision = *revision;
                target.file = Some(path.clone());
            }
        }
        let (title, latest) = match self.named(id, visible)? {
            Named::Live(title, latest) => (title, latest),
            Named::Archived => {
                target.missing = Some(format!("{id} is archived"));
                return Ok(target);
            }
            Named::None => {
                target.missing = Some(format!("No document {id}"));
                return Ok(target);
            }
        };
        if let Some(n) = target.revision.filter(|n| *n == 0 || *n > latest) {
            target.missing = Some(format!("{id} has no revision {n}"));
        } else if let QuickTarget::Comment(n) = link.target
            && self.find_comment(id, n)?.is_none()
        {
            target.missing = Some(format!("{id} has no comment {n}"));
        } else if let QuickTarget::Approval(n) = link.target
            && self.find_approval(id, n)?.is_none()
        {
            target.missing = Some(format!("{id} has no approval A{n}"));
        } else if let QuickTarget::File { revision, path } = &link.target {
            match self.named_file(id, *revision, path)? {
                Ok(file) => target.file = file,
                Err(missing) => target.missing = Some(missing),
            }
        }
        if target.missing.is_none() {
            target.title = Some(title);
        }
        Ok(target)
    }

    /// The sub-file `path` names in the live document `id` at `revision`
    /// (`None` for the main file), or why it names none.
    fn named_file(
        &self,
        id: &str,
        revision: Option<u64>,
        path: &str,
    ) -> Result<Result<Option<String>, String>, Error> {
        let files = self.link_files(id, revision)?;
        if path.eq_ignore_ascii_case(&files.main) {
            return Ok(Ok(None));
        }
        Ok(match files.find(path, || self.short_form_list(id)) {
            FileMatch::Found(file) => Ok(Some(file.to_owned())),
            FileMatch::Ambiguous(named) => Err(format!(
                "{path} matches {} files of {id}: {}",
                named.len(),
                named.join(", ")
            )),
            FileMatch::Missing => Err(match revision {
                Some(n) => format!("{id} had no file {path} at revision {n}"),
                None if files.archived.iter().any(|f| f.eq_ignore_ascii_case(path)) => {
                    format!("{path} of {id} is archived")
                }
                None => format!("{id} has no file {path}"),
            }),
        })
    }

    fn named(&self, id: &str, visible: Option<&[String]>) -> Result<Named, Error> {
        Ok(match db::get_document(&self.conn, id)? {
            Some(row) if visible.is_some_and(|v| !v.contains(&row.project)) => Named::None,
            Some(row) if row.archived_at.is_some() => Named::Archived,
            Some(row) => Named::Live(row.title, row.revision),
            None => Named::None,
        })
    }

    /// The files and comments each quick link of `query` finds or leaves
    /// out: those that link to its document, or to its file. A link's
    /// revision, comment, approval or heading is not in the links table, so
    /// it is not looked at.
    pub(super) fn link_filters(
        &self,
        query: &Query,
        visible: Option<&[String]>,
    ) -> Result<LinkFilters, Error> {
        let mut filters = LinkFilters::default();
        let mut seen: Vec<(&str, Option<&str>, bool)> = Vec::new();
        for (links, excluded) in [(query.links(), false), (query.excluded_links(), true)] {
            for link in links {
                let file = match &link.target {
                    QuickTarget::File { path, .. } => Some(path.as_str()),
                    _ => None,
                };
                let key = (link.id.as_str(), file, excluded);
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                let (mut files, mut comments) = (Vec::new(), Vec::new());
                for edge in self.linking(&link.id, file, visible)? {
                    match (edge.source_comment, edge.source_file) {
                        (Some(n), _) => comments.push(format!("{}-{n}", edge.source)),
                        (None, Some(path)) => files.push(format!("{}/{path}", edge.source)),
                        (None, None) => files.push(edge.source),
                    }
                }
                filters.files.push(LinkFilter {
                    sources: files,
                    excluded,
                });
                filters.comments.push(LinkFilter {
                    sources: comments,
                    excluded,
                });
            }
        }
        Ok(filters)
    }

    /// The links to `id`, or to its file `path`, in other live documents,
    /// as the link map has them. For a document the caller may not see, as
    /// for one that does not exist, only the text that writes its ID (and
    /// `path`) counts: a wiki link would tell its title, and a short form
    /// its file's name.
    fn linking(
        &self,
        id: &str,
        path: Option<&str>,
        visible: Option<&[String]>,
    ) -> Result<Vec<Edge>, Error> {
        let live = matches!(self.named(id, visible)?, Named::Live(..));
        let mut wanted = path.map(str::to_owned);
        if live && let Some(path) = path {
            // A name that is no file's is looked for as written.
            if let Ok(file) = self.named_file(id, None, path)? {
                wanted = file;
            }
        }
        let mut edges = Vec::new();
        self.incoming_fields(id, &mut edges)?;
        if live {
            self.incoming_text(id, &mut edges)?;
        } else {
            self.incoming_as_written(id, &mut edges)?;
        }
        if let Some(wanted) = wanted {
            edges.retain(|edge| {
                edge.target_file
                    .as_ref()
                    .is_some_and(|file| file.eq_ignore_ascii_case(&wanted))
            });
        }
        Ok(edges)
    }
}
