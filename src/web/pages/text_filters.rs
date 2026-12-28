//! What the Search page says of the filters in its Words box (JD-168 D-16):
//! what they ask for, and why nothing can match when they and the page's own
//! filters exclude each other.

use crate::store::{FilterValues, TextFilters};

/// What the page's own controls choose; an empty list is every value.
pub(super) struct Controls<'a> {
    pub(super) projects: &'a [String],
    pub(super) types: &'a [String],
    pub(super) statuses: &'a [String],
}

/// `type plans or issues, not status done`; `None` without a filter.
pub(super) fn line(text: &TextFilters) -> Option<String> {
    let kinds = [
        ("type", &text.types),
        ("status", &text.statuses),
        ("project", &text.projects),
        ("tag", &text.tags),
    ];
    let part = |not: &str, name: &str, values: &[String]| {
        (!values.is_empty()).then(|| format!("{not}{name} {}", join(values, "or")))
    };
    let wanted = kinds
        .iter()
        .filter_map(|(name, values)| part("", name, &values.wanted));
    let excluded = kinds
        .iter()
        .filter_map(|(name, values)| part("not ", name, &values.excluded));
    let parts: Vec<String> = wanted.chain(excluded).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Why no document can match `text` and `controls` together, on a page that
/// searches the projects `in_set`; `None` when one can.
pub(super) fn reason(
    text: &TextFilters,
    controls: &Controls<'_>,
    in_set: &[String],
) -> Option<String> {
    let all = [&text.types, &text.statuses, &text.projects, &text.tags];
    if let Some(reason) = all.into_iter().find_map(undone) {
        return Some(reason);
    }
    let projects = &text.projects.wanted;
    if !projects.is_empty() && !projects.iter().any(|name| in_set.contains(name)) {
        let are = if projects.len() == 1 { "is" } else { "are" };
        let names = join(projects, "and");
        return Some(format!("{names} {are} not in your project set."));
    }
    [
        ("Types", &text.types, controls.types),
        ("Statuses", &text.statuses, controls.statuses),
        ("Projects", &text.projects, controls.projects),
    ]
    .into_iter()
    .find_map(|(name, values, chosen)| against(name, values, chosen))
}

/// Values the text asks for and leaves out again.
fn undone(values: &FilterValues) -> Option<String> {
    let left_out = |value: &String| {
        let mut excluded = values.excluded.iter();
        excluded.any(|other| other.to_lowercase() == value.to_lowercase())
    };
    (!values.wanted.is_empty() && values.wanted.iter().all(left_out)).then(|| {
        let wanted = join(&values.wanted, "or");
        let excluded = join(&values.excluded, "and");
        format!("Your text asks for {wanted} and leaves {excluded} out.")
    })
}

/// The text's `values` against those `chosen` in the control `name`.
fn against(name: &str, values: &FilterValues, chosen: &[String]) -> Option<String> {
    if chosen.is_empty() {
        return None;
    }
    let both: Vec<String> = chosen
        .iter()
        .filter(|v| values.wanted.is_empty() || values.wanted.contains(v))
        .cloned()
        .collect();
    if both.is_empty() {
        let (wanted, chosen) = (join(&values.wanted, "or"), join(chosen, "or"));
        return Some(format!(
            "Your text asks for {wanted} and the {name} filter for {chosen}."
        ));
    }
    both.iter().all(|v| values.excluded.contains(v)).then(|| {
        let (left_out, asked) = (join(&both, "and"), join(&both, "or"));
        format!("Your text leaves {left_out} out and the {name} filter asks for {asked}.")
    })
}

/// `values` as a sentence lists them: `a`, `a or b`, `a, b or c`.
fn join(values: &[String], word: &str) -> String {
    match values {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} {word} {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    fn values(wanted: &[&str], excluded: &[&str]) -> FilterValues {
        FilterValues {
            wanted: owned(wanted),
            excluded: owned(excluded),
        }
    }

    #[test]
    fn the_line_names_what_is_asked_for_then_what_is_left_out() {
        assert_eq!(line(&TextFilters::default()), None);
        let text = TextFilters {
            types: values(&["plans", "issues"], &[]),
            statuses: values(&[], &["done"]),
            projects: values(&["a", "b", "c"], &[]),
            tags: values(&["web"], &["old", "new"]),
        };
        assert_eq!(
            line(&text).as_deref(),
            Some(
                "type plans or issues, project a, b or c, tag web, not status done, not tag old \
                 or new"
            )
        );
    }

    #[test]
    fn a_reason_is_given_only_when_nothing_can_match() {
        let in_set = owned(&["alpha", "beta"]);
        let reason = |types: FilterValues, projects: FilterValues, chosen: &[&str]| {
            let text = TextFilters {
                types,
                projects,
                ..TextFilters::default()
            };
            let types = owned(chosen);
            let controls = Controls {
                projects: &[],
                types: &types,
                statuses: &[],
            };
            super::reason(&text, &controls, &in_set)
        };
        let any = || values(&[], &[]);
        for (types, projects, chosen) in [
            (any(), any(), &[][..]),
            (any(), any(), &["ideas"]),
            (values(&["plans", "ideas"], &["ideas"]), any(), &[]),
            (
                values(&["plans", "ideas"], &[]),
                any(),
                &["ideas", "issues"],
            ),
            (values(&[], &["plans"]), any(), &["plans", "ideas"]),
            (any(), values(&["beta", "webapp"], &[]), &[]),
            (any(), values(&[], &["webapp"]), &[]),
        ] {
            let found = reason(types.clone(), projects.clone(), chosen);
            assert_eq!(found, None, "{types:?} {projects:?} {chosen:?}");
        }
        for (types, projects, chosen, why) in [
            (
                any(),
                values(&["webapp", "tools"], &[]),
                &[][..],
                "webapp and tools are not in your project set.",
            ),
            // Of two that both are chosen, one asked for and left out.
            (
                values(&["plans", "ideas"], &["plans"]),
                any(),
                &["plans"],
                "Your text leaves plans out and the Types filter asks for plans.",
            ),
        ] {
            let found = reason(types, projects, chosen);
            assert_eq!(found.as_deref(), Some(why));
        }
    }
}
