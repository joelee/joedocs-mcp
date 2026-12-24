//! The status workflow's checks (JD-128 REQ-02 to REQ-04): while
//! `[status_workflow]` is on, a write that changes a main file's status
//! must follow the type's transitions and give a reason (its summary), and
//! a new document must start in one of the type's starting statuses. With
//! the workflow off nothing is checked. A sub-file's `status` is a custom
//! key and is never checked here.

use super::{Error, Settings, Store};

impl Store {
    /// The statuses a document of `doc_type` now in `status` may change
    /// to: with the status workflow on, the ones it allows; off, every
    /// status of the server but `status` itself (JD-156 D-11, D-12).
    #[must_use]
    pub fn status_choices(&self, doc_type: &str, status: &str) -> Vec<String> {
        let workflow = &self.settings.status_workflow;
        if workflow.enabled {
            workflow.next_for(doc_type, status).to_vec()
        } else {
            let mut statuses = self.settings.statuses.clone();
            statuses.retain(|s| s != status);
            statuses
        }
    }
}

/// Checks a main file's status going from `from` to `to` on a document of
/// `doc_type`, with `reason` the write's summary as the client gave it.
/// A status that keeps its value is no change and needs nothing.
pub(super) fn check_change(
    settings: &Settings,
    doc_type: &str,
    from: &str,
    to: &str,
    reason: Option<&str>,
) -> Result<(), Error> {
    let workflow = &settings.status_workflow;
    if !workflow.enabled || from == to {
        return Ok(());
    }
    if !workflow.allows(doc_type, from, to) {
        let next = workflow.next_for(doc_type, from);
        let allowed = if next.is_empty() {
            "none".to_owned()
        } else {
            next.join(", ")
        };
        return Err(Error::invalid(
            "status",
            format!(
                "a {doc_type} document cannot go from {from} to {to}; from {from} it may go to: {allowed}"
            ),
        ));
    }
    if reason.is_none_or(|r| r.trim().is_empty()) {
        return Err(Error::invalid(
            "summary",
            format!(
                "a status change needs a reason: give a summary saying why it goes from {from} to {to} (the status workflow is on)"
            ),
        ));
    }
    Ok(())
}

/// Checks that a new document of `doc_type` may start in `status`.
pub(super) fn check_start(settings: &Settings, doc_type: &str, status: &str) -> Result<(), Error> {
    let workflow = &settings.status_workflow;
    let initial = workflow.initial_for(doc_type);
    if !workflow.enabled || initial.iter().any(|s| s == status) {
        return Ok(());
    }
    Err(Error::invalid(
        "status",
        format!(
            "a new {doc_type} document cannot start as {status}; it may start as: {}",
            initial.join(", ")
        ),
    ))
}
