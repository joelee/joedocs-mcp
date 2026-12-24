//! The status workflow's checks (JD-128 REQ-02 to REQ-04): while
//! `[status_workflow]` is on, a write that changes a main file's status
//! must follow the type's transitions and give a reason (its summary), and
//! a new document must start in one of the type's starting statuses. With
//! the workflow off nothing is checked here, though the web interface still
//! offers and takes only the valid moves (JD-156 AMD01-REQ-07). A sub-file's `status` is a custom
//! key and is never checked here.

use super::{Error, Settings, Store};

impl Store {
    /// The statuses the web interface offers a document of `doc_type` now
    /// in `status`, with the status workflow on or off
    /// ([`crate::config::StatusWorkflowConfig::offered`]).
    #[must_use]
    pub fn status_choices(&self, doc_type: &str, status: &str) -> Vec<String> {
        let settings = &self.settings;
        settings
            .status_workflow
            .offered(doc_type, status, &settings.statuses)
    }

    /// Checks a status posted from a page, going from `from` to `to`,
    /// against what the page offered, while the workflow is off; while it is
    /// on, the write itself checks. A status the server does not have is
    /// left for the write to refuse.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] naming the statuses offered.
    pub fn check_offered(&self, doc_type: &str, from: &str, to: &str) -> Result<(), Error> {
        let settings = &self.settings;
        if settings.status_workflow.enabled
            || from == to
            || !settings.statuses.iter().any(|s| s == to)
        {
            return Ok(());
        }
        let offered = self.status_choices(doc_type, from);
        if offered.iter().any(|s| s == to) {
            return Ok(());
        }
        Err(not_a_move(doc_type, from, to, &offered))
    }
}

/// The refusal of a move from `from` to `to`, naming the ones allowed.
fn not_a_move(doc_type: &str, from: &str, to: &str, next: &[String]) -> Error {
    let allowed = if next.is_empty() {
        "none".to_owned()
    } else {
        next.join(", ")
    };
    Error::invalid(
        "status",
        format!(
            "a {doc_type} document cannot go from {from} to {to}; from {from} it may go to: {allowed}"
        ),
    )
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
        return Err(not_a_move(
            doc_type,
            from,
            to,
            workflow.next_for(doc_type, from),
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
