//! The link map on the document page (JD-121, JD-122): which linked
//! documents a viewer may see, and how much of each.

use super::pages::view::SessionView;
use crate::store::{self, DocumentInfo, Store};

/// How much of a linked document a viewer sees (JD-122 REQ-02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Visibility {
    /// In full: a node with its title, type and status, and its card.
    Full(Box<DocumentInfo>),
    /// Its ID only, as a muted node: it is outside the session's active
    /// project set. Its title is never sent.
    IdOnly,
    /// Not shown at all: archived or missing.
    Hidden,
}

/// The one visibility rule: what `view` sees of the linked document `id`.
///
/// # Errors
///
/// Returns database errors; a missing, archived or malformed document is
/// [`Visibility::Hidden`].
#[expect(dead_code, reason = "the map that uses it is drawn in JD-122 STEP-03")]
pub(crate) fn visibility(
    store: &Store,
    view: &SessionView,
    id: &str,
) -> Result<Visibility, store::Error> {
    seen_as(store.document_info(id), view)
}

/// [`visibility`] for the result of looking the document up.
fn seen_as(
    found: Result<DocumentInfo, store::Error>,
    view: &SessionView,
) -> Result<Visibility, store::Error> {
    match found {
        Ok(info) if view.covers(&info.project) => Ok(Visibility::Full(Box::new(info))),
        Ok(_) => Ok(Visibility::IdOnly),
        Err(
            store::Error::NotFound(_) | store::Error::Archived(_) | store::Error::Invalid { .. },
        ) => Ok(Visibility::Hidden),
        Err(other) => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectSet, ProjectSets};

    fn info(project: &str) -> DocumentInfo {
        DocumentInfo {
            id: "JD-2".into(),
            project: project.into(),
            doc_type: "plans".into(),
            title: "A plan".into(),
            status: "draft".into(),
            revision: 1,
            path: "p.md".into(),
            created: "t".into(),
            created_by: "k".into(),
            updated: "t".into(),
            updated_by: "k".into(),
            client: "c".into(),
            multifile: false,
            files: 0,
        }
    }

    fn working_on(projects: &[&str]) -> SessionView {
        SessionView::from_sets(ProjectSets {
            active: Some("s1".into()),
            sets: vec![ProjectSet {
                id: "s1".into(),
                name: "Work".into(),
                projects: projects.iter().map(|p| (*p).to_owned()).collect(),
            }],
        })
    }

    #[test]
    fn linked_documents_show_in_full_by_id_only_or_not_at_all() {
        let all = SessionView::all();
        let set = working_on(&["joedocs"]);
        assert_eq!(
            seen_as(Ok(info("joedocs")), &all).unwrap(),
            Visibility::Full(Box::new(info("joedocs")))
        );
        assert_eq!(
            seen_as(Ok(info("joedocs")), &set).unwrap(),
            Visibility::Full(Box::new(info("joedocs")))
        );
        assert_eq!(
            seen_as(Ok(info("other")), &all).unwrap(),
            Visibility::Full(Box::new(info("other")))
        );
        assert_eq!(
            seen_as(Ok(info("other")), &set).unwrap(),
            Visibility::IdOnly
        );
        for gone in [
            store::Error::NotFound("JD-9".into()),
            store::Error::Archived("JD-9".into()),
        ] {
            assert_eq!(seen_as(Err(gone), &set).unwrap(), Visibility::Hidden);
        }
        assert!(
            seen_as(
                Err(store::Error::Io {
                    action: "read",
                    path: "x".into(),
                    source: std::io::Error::other("disk"),
                }),
                &all
            )
            .is_err()
        );
    }
}
