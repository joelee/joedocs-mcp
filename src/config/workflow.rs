//! The status workflow (`[status_workflow]`, JD-128 REQ-01): the statuses a
//! new document may start in, and the statuses each status may change to,
//! globally and per document type.
//!
//! A type's table replaces only the entries it lists: its `initial` when
//! it is not empty, and its transitions status by status (D-01). Off by
//! default; while off nothing is checked.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The `[status_workflow]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StatusWorkflowConfig {
    /// Whether status writes are checked. Off by default.
    pub enabled: bool,
    /// The statuses a new document may start in.
    pub initial: Vec<String>,
    /// For each status, the statuses it may change to.
    pub transitions: BTreeMap<String, Vec<String>>,
    /// Per-type overrides, by document type.
    pub types: BTreeMap<String, TypeWorkflow>,
}

/// One type's overrides (`[status_workflow.types.<type>]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TypeWorkflow {
    /// The type's starting statuses; empty means the global list.
    pub initial: Vec<String>,
    /// The type's transitions, replacing the global entry of each status
    /// listed here.
    pub transitions: BTreeMap<String, Vec<String>>,
}

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

fn table(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    entries
        .iter()
        .map(|(status, next)| ((*status).to_owned(), owned(next)))
        .collect()
}

impl Default for StatusWorkflowConfig {
    fn default() -> Self {
        let types = [
            (
                "issues",
                TypeWorkflow {
                    initial: Vec::new(),
                    transitions: table(&[
                        (
                            "draft",
                            &["review", "done", "rejected", "superseded", "parked"],
                        ),
                        (
                            "review",
                            &["draft", "done", "rejected", "superseded", "parked"],
                        ),
                        ("done", &["draft", "review"]),
                        ("rejected", &["draft", "review"]),
                        ("superseded", &["draft", "review"]),
                        ("parked", &["draft", "review"]),
                    ]),
                },
            ),
            (
                "reviews",
                TypeWorkflow {
                    initial: owned(&["review", "done"]),
                    transitions: table(&[
                        ("review", &["done", "superseded"]),
                        ("done", &["review", "superseded"]),
                    ]),
                },
            ),
            (
                "research",
                TypeWorkflow {
                    initial: Vec::new(),
                    transitions: table(&[
                        ("draft", &["approved", "parked", "rejected"]),
                        ("approved", &["done", "parked", "rejected"]),
                        ("parked", &["draft", "approved"]),
                    ]),
                },
            ),
        ]
        .into_iter()
        .map(|(name, workflow)| (name.to_owned(), workflow))
        .collect();
        Self {
            enabled: false,
            initial: owned(&["draft"]),
            transitions: table(&[
                ("draft", &["review", "approved", "rejected", "parked"]),
                (
                    "review",
                    &["approved", "done", "rejected", "superseded", "parked"],
                ),
                (
                    "approved",
                    &["in-progress", "rejected", "superseded", "done"],
                ),
                ("in-progress", &["review", "rejected", "superseded"]),
                ("rejected", &["draft"]),
                ("superseded", &[]),
                ("done", &[]),
                ("parked", &["draft", "review"]),
            ]),
            types,
        }
    }
}

impl StatusWorkflowConfig {
    /// The statuses a new document of `doc_type` may start in.
    #[must_use]
    pub fn initial_for(&self, doc_type: &str) -> &[String] {
        match self.types.get(doc_type) {
            Some(t) if !t.initial.is_empty() => &t.initial,
            _ => &self.initial,
        }
    }

    /// The statuses a document of `doc_type` in status `from` may change
    /// to: the type's entry for `from`, else the global one, else none.
    #[must_use]
    pub fn next_for(&self, doc_type: &str, from: &str) -> &[String] {
        self.entry(doc_type, from).map_or(&[], Vec::as_slice)
    }

    /// The type's entry for `from`, else the global one.
    fn entry(&self, doc_type: &str, from: &str) -> Option<&Vec<String>> {
        self.types
            .get(doc_type)
            .and_then(|t| t.transitions.get(from))
            .or_else(|| self.transitions.get(from))
    }

    /// The statuses the web interface offers a document of `doc_type` in
    /// status `from`, on a server with `statuses`: the ones it may change
    /// to, with the workflow on or off (JD-156 AMD01-REQ-07). While it is
    /// off, a status with no entry, or whose entry names none of
    /// `statuses`, offers every other one: a server with its own statuses
    /// could not change it otherwise (AMD01-D-03). An empty entry is no
    /// move at all, and so is one that names only `from` (AMD02-REQ-02).
    #[must_use]
    pub fn offered(&self, doc_type: &str, from: &str, statuses: &[String]) -> Vec<String> {
        if self.enabled {
            return self.next_for(doc_type, from).to_vec();
        }
        let others = || statuses.iter().filter(|s| *s != from).cloned();
        match self.entry(doc_type, from) {
            Some(next) if next.is_empty() => Vec::new(),
            Some(next) if statuses.iter().any(|s| next.contains(s)) => next
                .iter()
                .filter(|s| *s != from && statuses.contains(s))
                .cloned()
                .collect(),
            _ => others().collect(),
        }
    }

    /// Whether a document of `doc_type` may go from `from` to `to`. A
    /// status that keeps its value is never a transition, so it is always
    /// allowed.
    #[must_use]
    pub fn allows(&self, doc_type: &str, from: &str, to: &str) -> bool {
        from == to || self.next_for(doc_type, from).iter().any(|s| s == to)
    }

    /// The workflow without the default's entries a server cannot use, for
    /// validation: a type's table equal to the default's, for a type the
    /// server does not list, and a status's entry equal to the default's,
    /// for a status the server does not list. A server with its own types
    /// or statuses cannot remove them (files merge into the defaults), so
    /// they are dropped quietly, as `documents.active_statuses`'s default
    /// names are; everything an operator sets is checked.
    #[must_use]
    pub(super) fn without_unused_defaults(&self, statuses: &[String], types: &[String]) -> Self {
        let defaults = Self::default();
        let listed = |status: &String| statuses.contains(status);
        let keep = |own: &BTreeMap<String, Vec<String>>,
                    default: Option<&BTreeMap<String, Vec<String>>>| {
            own.iter()
                .filter(|(from, next)| {
                    listed(from) || default.and_then(|d| d.get(*from)) != Some(*next)
                })
                .map(|(from, next)| (from.clone(), next.clone()))
                .collect()
        };
        Self {
            enabled: self.enabled,
            initial: self.initial.clone(),
            transitions: keep(&self.transitions, Some(&defaults.transitions)),
            types: self
                .types
                .iter()
                .filter(|(name, own)| {
                    types.contains(name) || defaults.types.get(*name) != Some(*own)
                })
                .map(|(name, own)| {
                    let default = defaults.types.get(name).map(|d| &d.transitions);
                    (
                        name.clone(),
                        TypeWorkflow {
                            initial: own.initial.clone(),
                            transitions: keep(&own.transitions, default),
                        },
                    )
                })
                .collect(),
        }
    }

    /// Every status the workflow names, with the dotted key it is under,
    /// for validation.
    pub(super) fn named_statuses(&self) -> Vec<(&'static str, String, &str)> {
        let mut named = Vec::new();
        for status in &self.initial {
            named.push((
                "status_workflow.initial",
                "status_workflow.initial".to_owned(),
                status.as_str(),
            ));
        }
        for (from, next) in &self.transitions {
            let path = format!("status_workflow.transitions.{from}");
            for status in std::iter::once(from).chain(next) {
                named.push(("status_workflow.transitions", path.clone(), status.as_str()));
            }
        }
        for (doc_type, workflow) in &self.types {
            for status in &workflow.initial {
                named.push((
                    "status_workflow.types",
                    format!("status_workflow.types.{doc_type}.initial"),
                    status.as_str(),
                ));
            }
            for (from, next) in &workflow.transitions {
                let path = format!("status_workflow.types.{doc_type}.transitions.{from}");
                for status in std::iter::once(from).chain(next) {
                    named.push(("status_workflow.types", path.clone(), status.as_str()));
                }
            }
        }
        named
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(values: &[&str]) -> Vec<String> {
        owned(values)
    }

    #[test]
    fn a_page_offers_the_valid_moves_with_the_workflow_off_too() {
        // JD-156 AMD01-REQ-07.
        let statuses = crate::config::Config::default().documents.statuses;
        let mut w = StatusWorkflowConfig::default();
        for enabled in [false, true] {
            w.enabled = enabled;
            for (doc_type, from, want) in [
                ("plans", "parked", &["draft", "review"][..]),
                (
                    "plans",
                    "draft",
                    &["review", "approved", "rejected", "parked"],
                ),
                ("plans", "done", &[]),
                ("issues", "done", &["draft", "review"]),
                // The maintainer kept this one (AMD01-D-05).
                ("research", "parked", &["draft", "approved"]),
            ] {
                assert_eq!(
                    w.offered(doc_type, from, &statuses),
                    want,
                    "{doc_type} {from}, enabled: {enabled}"
                );
            }
        }
        // The configuration's own moves replace the defaults.
        w.enabled = false;
        w.transitions
            .insert("done".to_owned(), list(&["draft", "elsewhere"]));
        assert_eq!(w.offered("plans", "done", &statuses), ["draft"]);
    }

    #[test]
    fn a_status_the_workflow_does_not_cover_offers_every_other_one_while_it_is_off() {
        // AMD01-D-03: a server with its own statuses.
        let statuses = list(&["open", "draft", "closed"]);
        let mut w = StatusWorkflowConfig::default();
        assert_eq!(w.offered("plans", "open", &statuses), ["draft", "closed"]);
        // `draft` has an entry, but it names none of this server's.
        assert_eq!(w.offered("plans", "draft", &statuses), ["open", "closed"]);
        w.transitions.insert("closed".to_owned(), Vec::new());
        assert_eq!(w.offered("plans", "closed", &statuses), [""; 0]);
        // An entry that names only the status itself is no move (AMD02-REQ-02),
        // whatever unknown names stand beside it; unknown names alone are
        // still an entry this server cannot use.
        for (entry, want) in [
            (&["open"][..], &[][..]),
            (&["open", "elsewhere"], &[]),
            (&["open", "closed"], &["closed"]),
            (&["elsewhere"], &["draft", "closed"]),
        ] {
            w.transitions.insert("open".to_owned(), list(entry));
            assert_eq!(w.offered("plans", "open", &statuses), want, "{entry:?}");
        }
        w.transitions.remove("open");
        w.enabled = true;
        assert_eq!(w.offered("plans", "open", &statuses), [""; 0]);
    }

    #[test]
    fn the_defaults_are_req_01s() {
        let w = StatusWorkflowConfig::default();
        assert!(!w.enabled);
        assert_eq!(w.initial, ["draft"]);
        let global = [
            ("draft", &["review", "approved", "rejected", "parked"][..]),
            (
                "review",
                &["approved", "done", "rejected", "superseded", "parked"],
            ),
            (
                "approved",
                &["in-progress", "rejected", "superseded", "done"],
            ),
            ("in-progress", &["review", "rejected", "superseded"]),
            ("rejected", &["draft"]),
            ("superseded", &[]),
            ("done", &[]),
            ("parked", &["draft", "review"]),
        ];
        assert_eq!(w.transitions.len(), global.len());
        for (from, next) in global {
            assert_eq!(w.transitions[from], list(next), "{from}");
        }
        assert_eq!(
            w.types.keys().collect::<Vec<_>>(),
            ["issues", "research", "reviews"]
        );
        let issues = &w.types["issues"];
        assert_eq!(issues.initial, Vec::<String>::new());
        for (from, next) in [
            (
                "draft",
                &["review", "done", "rejected", "superseded", "parked"][..],
            ),
            (
                "review",
                &["draft", "done", "rejected", "superseded", "parked"],
            ),
            ("done", &["draft", "review"]),
            ("rejected", &["draft", "review"]),
            ("superseded", &["draft", "review"]),
            ("parked", &["draft", "review"]),
        ] {
            assert_eq!(issues.transitions[from], list(next), "issues {from}");
        }
        assert_eq!(issues.transitions.len(), 6);
        let reviews = &w.types["reviews"];
        assert_eq!(reviews.initial, ["review", "done"]);
        assert_eq!(reviews.transitions.len(), 2);
        assert_eq!(reviews.transitions["review"], ["done", "superseded"]);
        assert_eq!(reviews.transitions["done"], ["review", "superseded"]);
        let research = &w.types["research"];
        assert_eq!(research.initial, Vec::<String>::new());
        assert_eq!(research.transitions.len(), 3);
        assert_eq!(
            research.transitions["draft"],
            ["approved", "parked", "rejected"]
        );
        assert_eq!(
            research.transitions["approved"],
            ["done", "parked", "rejected"]
        );
        assert_eq!(research.transitions["parked"], ["draft", "approved"]);
    }

    #[test]
    fn a_types_table_replaces_only_the_statuses_it_lists() {
        let w = StatusWorkflowConfig::default();
        // AC-06: issues done -> draft allowed, plans done -> draft refused.
        assert!(w.allows("issues", "done", "draft"));
        assert!(!w.allows("plans", "done", "draft"));
        // A status issues does not list comes from the global table.
        assert_eq!(
            w.next_for("issues", "approved"),
            ["in-progress", "rejected", "superseded", "done"]
        );
        // Starting statuses: reviews their own, others the global list.
        assert_eq!(w.initial_for("reviews"), ["review", "done"]);
        assert_eq!(w.initial_for("issues"), ["draft"]);
        assert_eq!(w.initial_for("plans"), ["draft"]);
        // A status with no entry anywhere goes nowhere.
        assert_eq!(
            w.next_for("plans", "no-such"),
            Vec::<String>::new().as_slice()
        );
    }

    #[test]
    fn the_defaults_a_server_cannot_use_are_dropped_for_validation() {
        let w = StatusWorkflowConfig::default();
        let statuses = list(&[
            "draft",
            "review",
            "approved",
            "done",
            "rejected",
            "superseded",
            "parked",
        ]);
        let types = list(&["home", "plans", "issues"]);
        let used = w.without_unused_defaults(&statuses, &types);
        // in-progress's default entry goes; approved's stays, naming it.
        assert!(!used.transitions.contains_key("in-progress"));
        assert!(used.transitions["approved"].contains(&"in-progress".to_owned()));
        // reviews and research are not listed types: their defaults go.
        assert_eq!(used.types.keys().collect::<Vec<_>>(), ["issues"]);
        // An entry an operator changed is kept, listed or not.
        let mut own = w.clone();
        own.transitions
            .insert("in-progress".into(), list(&["done"]));
        if let Some(reviews) = own.types.get_mut("reviews") {
            reviews.initial = list(&["review"]);
        }
        let used = own.without_unused_defaults(&statuses, &types);
        assert_eq!(used.transitions["in-progress"], ["done"]);
        assert!(used.types.contains_key("reviews"));
    }

    #[test]
    fn a_status_that_keeps_its_value_is_never_a_transition() {
        let w = StatusWorkflowConfig::default();
        assert!(w.allows("plans", "done", "done"));
        assert!(w.allows("plans", "superseded", "superseded"));
        assert!(!w.allows("plans", "superseded", "draft"));
    }
}
