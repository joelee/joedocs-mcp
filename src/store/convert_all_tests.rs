//! Store tests of the 0.7.0 conversion (JD-124 STEP-09, REQ-12): every
//! live single-file document becomes multi-file in one commit, a second
//! run does nothing, an archived single-file document comes back as a
//! folder, and `check` names any single-file document left.

use super::super::*;
use super::{actor, fixture, git_for, new_doc, update};

#[test]
fn every_live_single_file_document_converts_in_one_commit() {
    let mut fx = fixture();
    let one = fx.store.create(&actor(), new_doc("One")).unwrap();
    let two = fx.store.create(&actor(), new_doc("Two")).unwrap();
    fx.store
        .update(&actor(), update(&two.id, "Changed\n", 1))
        .unwrap();
    let multi = fx
        .store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                ..new_doc("Roadmap")
            },
        )
        .unwrap();
    let gone = fx.store.create(&actor(), new_doc("Gone")).unwrap();
    fx.store.archive(&actor(), &gone.id, "old").unwrap();
    let commits = git_for(&fx.paths).log().unwrap().len();

    let converted = fx.store.convert_all(&actor()).unwrap();
    assert_eq!(
        converted
            .documents
            .iter()
            .map(|d| (d.document_id.as_str(), d.revision))
            .collect::<Vec<_>>(),
        [(one.id.as_str(), 2), (two.id.as_str(), 3)]
    );
    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 1, "one commit");
    let last = log.last().unwrap();
    let trailers: Vec<&str> = last
        .trailers
        .iter()
        .filter(|(key, _)| key == "JoeDocs-Converted")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(trailers, [format!("{} 2", one.id), format!("{} 3", two.id)]);
    let info = fx.store.document_info(&two.id).unwrap();
    assert!(info.multifile);
    assert_eq!(info.path, "joedocs/plans/Two/Two.md");
    assert!(!fx.paths.home.join("joedocs/plans/Two.md").exists());
    let history = fx.store.history(&two.id, 1, 10).unwrap();
    assert_eq!(history.revisions[0].action, "convert");
    // The multi-file and archived documents are left as they were.
    assert_eq!(fx.store.document_info(&multi.id).unwrap().revision, 1);
    assert_eq!(fx.store.archived(None, None).unwrap().len(), 1);
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0, "{report:?}");

    // Nothing left: no commit.
    let again = fx.store.convert_all(&actor()).unwrap();
    assert_eq!(again.documents, []);
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits + 1);
}

#[test]
fn an_archived_single_file_document_comes_back_as_a_folder() {
    let mut fx = fixture();
    let gone = fx.store.create(&actor(), new_doc("Gone")).unwrap();
    fx.store.archive(&actor(), &gone.id, "old").unwrap();
    let restored = fx.store.unarchive(&actor(), &gone.id).unwrap();
    assert_eq!(restored.revision, 4, "restored, then converted");
    assert_eq!(restored.path, "joedocs/plans/Gone/Gone.md");
    let history = fx.store.history(&gone.id, 1, 10).unwrap();
    let actions: Vec<&str> = history
        .revisions
        .iter()
        .map(|r| r.action.as_str())
        .collect();
    assert_eq!(actions, ["convert", "unarchive", "archive", "create"]);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn a_document_changed_by_hand_is_left_and_check_names_it() {
    let mut fx = fixture();
    let one = fx.store.create(&actor(), new_doc("One")).unwrap();
    let two = fx.store.create(&actor(), new_doc("Two")).unwrap();
    std::fs::write(fx.paths.home.join("joedocs/plans/One.md"), "By hand\n").unwrap();
    assert!(fx.store.has_documents_to_convert().unwrap());
    let converted = fx.store.convert_all(&actor()).unwrap();
    assert_eq!(converted.documents.len(), 1);
    assert_eq!(converted.documents[0].document_id, two.id);
    assert_eq!(
        converted.skipped,
        [format!(
            "{} joedocs/plans/One.md (its file was changed by hand)",
            one.id
        )]
    );
    let report = fx.store.check().unwrap();
    assert_eq!(
        report.single_file,
        [format!("{} joedocs/plans/One.md", one.id)]
    );
    // Nothing left that converts.
    assert!(!fx.store.has_documents_to_convert().unwrap());
}

/// A single-file "Plan" whose two folder names, `Plan/` and `Plan (<id>)/`,
/// are taken by other documents (JD-124 AMD01-REQ-02); returns its ID.
fn blocked_plan(fx: &mut super::Fixture) -> String {
    let plan = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    for title in ["Plan".to_owned(), format!("Plan ({})", plan.id)] {
        fx.store
            .create(
                &actor(),
                NewDocument {
                    multifile: true,
                    ..new_doc(&title)
                },
            )
            .unwrap();
    }
    plan.id
}

#[test]
fn a_document_with_no_free_folder_name_is_left_and_the_rest_convert() {
    let mut fx = fixture();
    let plan = blocked_plan(&mut fx);
    let other = fx.store.create(&actor(), new_doc("Other")).unwrap();
    let commits = git_for(&fx.paths).log().unwrap().len();
    assert!(fx.store.has_documents_to_convert().unwrap());

    let converted = fx.store.convert_all(&actor()).unwrap();
    assert_eq!(
        converted
            .documents
            .iter()
            .map(|d| d.document_id.as_str())
            .collect::<Vec<_>>(),
        [other.id.as_str()]
    );
    assert_eq!(converted.skipped.len(), 1);
    assert!(
        converted.skipped[0].starts_with(&format!("{plan} joedocs/plans/Plan.md (no free folder")),
        "{:?}",
        converted.skipped
    );
    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 1, "one commit");
    assert!(
        !log.last()
            .unwrap()
            .trailers
            .iter()
            .any(|(_, value)| value.starts_with(&format!("{plan} "))),
        "the blocked document is not in the commit"
    );
    let info = fx.store.document_info(&plan).unwrap();
    assert!(!info.multifile);
    assert_eq!(info.revision, 1);
    assert_eq!(info.path, "joedocs/plans/Plan.md");
    let report = fx.store.check().unwrap();
    assert_eq!(
        report.single_file,
        [format!("{plan} joedocs/plans/Plan.md")]
    );
    // Nothing left that converts: `serve` does not back up and retry at
    // every start, and a second run changes nothing.
    assert!(!fx.store.has_documents_to_convert().unwrap());
    let again = fx.store.convert_all(&actor()).unwrap();
    assert_eq!(again.documents, []);
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits + 1);
    // The index rebuilt from the history is the same.
    let before = format!("{:?}", crate::db::live_documents(&fx.store.conn).unwrap());
    fx.store.reindex().unwrap();
    let after = format!("{:?}", crate::db::live_documents(&fx.store.conn).unwrap());
    assert_eq!(before, after);
}

/// JD-124 AMD02-REQ-03: when every single-file document is blocked, the
/// preview lists them with their reasons and writes nothing.
#[test]
fn the_preview_lists_blocked_documents_without_writing() {
    let mut fx = fixture();
    let plan = blocked_plan(&mut fx);
    let commits = git_for(&fx.paths).log().unwrap().len();
    let preview = fx.store.conversion_preview().unwrap();
    assert_eq!(preview.convertible, 0);
    assert_eq!(
        preview.skipped,
        [format!(
            "{plan} joedocs/plans/Plan.md (no free folder name: rename it, then convert again)"
        )]
    );
    assert!(!fx.store.has_documents_to_convert().unwrap());
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits);
    assert!(!fx.store.document_info(&plan).unwrap().multifile);
    // With one that converts, it is counted too.
    fx.store.create(&actor(), new_doc("Other")).unwrap();
    let preview = fx.store.conversion_preview().unwrap();
    assert_eq!((preview.convertible, preview.skipped.len()), (1, 1));
}

#[test]
fn restoring_an_archived_document_with_no_free_folder_name_succeeds_with_a_warning() {
    let mut fx = fixture();
    let plan = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store.archive(&actor(), &plan.id, "old").unwrap();
    for title in ["Plan".to_owned(), format!("Plan ({})", plan.id)] {
        fx.store
            .create(
                &actor(),
                NewDocument {
                    multifile: true,
                    ..new_doc(&title)
                },
            )
            .unwrap();
    }
    let restored = fx.store.unarchive(&actor(), &plan.id).unwrap();
    assert_eq!(restored.revision, 3, "restored, not converted");
    assert_eq!(restored.path, "joedocs/plans/Plan.md");
    assert_eq!(restored.warnings.len(), 1, "{:?}", restored.warnings);
    assert!(
        restored.warnings[0].contains("joedocs check"),
        "{:?}",
        restored.warnings
    );
    let info = fx.store.document_info(&plan.id).unwrap();
    assert!(!info.multifile);
    assert_eq!(fx.store.archived(None, None).unwrap().len(), 0);
    assert_eq!(
        fx.store.check().unwrap().single_file,
        [format!("{} joedocs/plans/Plan.md", plan.id)]
    );
}
