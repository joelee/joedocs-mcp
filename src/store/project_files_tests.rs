//! Store tests of a project's own files, `AGENTS.md` and `ABOUT.md`
//! (JD-89 STEP-01): where they live, how they are committed, their project
//! revision, and the checks that guard them.

use super::super::*;
use super::{Fixture, actor, fixture, git_for, new_doc, read};

fn write(
    fx: &mut Fixture,
    file: ProjectFile,
    content: &str,
    expected: u64,
) -> Result<ProjectWritten, Error> {
    fx.store.write_project_file(
        &actor(),
        &ProjectWrite {
            project: "joedocs",
            file,
            content,
            expected_revision: expected,
            summary: None,
        },
    )
}

#[test]
fn writes_raise_one_project_revision_and_keep_the_content_verbatim() {
    let mut fx = fixture();
    let empty = fx.store.project_files("joedocs", None).unwrap();
    assert_eq!(empty.revision, 0);
    assert_eq!((empty.agents, empty.about), (None, None));

    let agents = "---\nnot: front matter\n---\n# Rules\n\nBe kind.\n";
    let first = write(&mut fx, ProjectFile::Agents, agents, 0).unwrap();
    assert_eq!((first.project.as_str(), first.revision), ("joedocs", 1));
    assert_eq!(read(&fx, "joedocs/AGENTS.md"), agents);
    let second = write(&mut fx, ProjectFile::About, "About us\n", 1).unwrap();
    assert_eq!(second.revision, 2);

    let latest = fx.store.project_files("joedocs", None).unwrap();
    assert_eq!(latest.revision, 2);
    assert_eq!(latest.agents.as_deref(), Some(agents));
    assert_eq!(latest.about.as_deref(), Some("About us\n"));
    let change = latest.change.unwrap();
    assert_eq!(
        (change.file, change.author.as_str(), change.client.as_str()),
        (ProjectFile::About, "laptop", "claude-code")
    );

    let at_one = fx.store.project_files("joedocs", Some(1)).unwrap();
    assert_eq!(at_one.revision, 1);
    assert_eq!(at_one.latest_revision, 2);
    assert_eq!(at_one.agents.as_deref(), Some(agents));
    assert_eq!(at_one.about, None);
    assert_eq!(
        fx.store.project_files("joedocs", Some(0)).unwrap().agents,
        None
    );
    assert!(matches!(
        fx.store.project_files("joedocs", Some(3)),
        Err(Error::Invalid {
            field: "version",
            ..
        })
    ));
    assert_eq!(
        fx.store.project_revisions().unwrap().get("joedocs"),
        Some(&2)
    );
    let history = fx.store.project_history("joedocs").unwrap();
    let files: Vec<_> = history.iter().map(|r| (r.revision, r.file)).collect();
    assert_eq!(files, [(1, ProjectFile::Agents), (2, ProjectFile::About)]);
}

#[test]
fn a_project_file_commit_carries_only_trailers_older_releases_know() {
    let mut fx = fixture();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    fx.store
        .write_project_file(
            &actor(),
            &ProjectWrite {
                project: "joedocs",
                file: ProjectFile::About,
                content: "About\n",
                expected_revision: 1,
                summary: Some("  Say   who we are "),
            },
        )
        .unwrap();
    let log = git_for(&fx.paths).log().unwrap();
    let [first, second] = &log[..] else {
        panic!("two commits, got {log:?}");
    };
    assert_eq!(first.subject, "Update AGENTS.md of joedocs");
    assert_eq!(second.subject, "Say who we are");
    for (commit, revision, path) in [
        (first, "1", "joedocs/AGENTS.md"),
        (second, "2", "joedocs/ABOUT.md"),
    ] {
        assert_eq!(commit.author, "laptop");
        assert_eq!(
            commit.trailers,
            [
                ("JoeDocs-Revision".to_owned(), revision.to_owned()),
                ("JoeDocs-Client".to_owned(), "claude-code".to_owned()),
            ]
        );
        let paths: Vec<&str> = commit.changes.iter().map(|(_, p)| p.as_str()).collect();
        assert_eq!(paths, [path]);
    }
}

#[test]
fn bad_writes_are_refused_and_change_nothing() {
    let mut fx = fixture();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    assert!(matches!(
        write(&mut fx, ProjectFile::About, "x", 0),
        Err(Error::ProjectConflict {
            expected: 0,
            current: 1,
            ..
        })
    ));
    assert!(matches!(
        write(&mut fx, ProjectFile::About, "", 1),
        Err(Error::Invalid {
            field: "content",
            ..
        })
    ));
    assert!(matches!(
        write(&mut fx, ProjectFile::Agents, "Rules\n", 1),
        Err(Error::Invalid {
            field: "content",
            ..
        })
    ));
    let limit =
        usize::try_from(Settings::from_config(&Config::default()).max_document_bytes).unwrap();
    assert!(matches!(
        write(&mut fx, ProjectFile::About, &"x".repeat(limit + 1), 1),
        Err(Error::TooLarge { .. })
    ));
    for project in ["JD", "missing"] {
        let refused = fx.store.write_project_file(
            &actor(),
            &ProjectWrite {
                project,
                file: ProjectFile::About,
                content: "x",
                expected_revision: 1,
                summary: None,
            },
        );
        assert!(
            matches!(refused, Err(Error::ProjectNotFound(_))),
            "{refused:?}"
        );
        assert!(matches!(
            fx.store.project_files(project, None),
            Err(Error::ProjectNotFound(_))
        ));
    }
    assert_eq!(fx.store.project_files("joedocs", None).unwrap().revision, 1);
    assert!(!fx.paths.home.join("joedocs/ABOUT.md").exists());
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), 1);
}

#[test]
fn a_failed_commit_leaves_the_vault_as_it_was() {
    let mut fx = fixture();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    fx.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(write(&mut fx, ProjectFile::Agents, "New rules\n", 1).is_err());
    assert!(write(&mut fx, ProjectFile::About, "About\n", 1).is_err());
    assert_eq!(read(&fx, "joedocs/AGENTS.md"), "Rules\n");
    assert!(!fx.paths.home.join("joedocs/ABOUT.md").exists());
    fx.fail.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        write(&mut fx, ProjectFile::About, "About\n", 1)
            .unwrap()
            .revision,
        2
    );
}

#[test]
fn the_index_head_moves_so_document_writes_go_on() {
    let mut fx = fixture();
    let created = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    assert!(!fx.store.needs_reindex().unwrap());
    let updated = fx
        .store
        .update(
            &actor(),
            Update {
                id: created.id.clone(),
                content: "Next\n".into(),
                expected_revision: created.revision,
                ..Update::default()
            },
        )
        .unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(super::legacy_problems(&fx.store.check().unwrap()), 0);
}

#[test]
fn hand_edits_refuse_writes_and_check_reports_them() {
    let mut fx = fixture();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    assert_eq!(fx.store.check().unwrap(), CheckReport::default());

    std::fs::write(fx.paths.home.join("joedocs/AGENTS.md"), "Edited\n").unwrap();
    std::fs::write(fx.paths.home.join("joedocs/ABOUT.md"), "By hand\n").unwrap();
    assert!(matches!(
        write(&mut fx, ProjectFile::Agents, "New\n", 1),
        Err(Error::ProjectIntegrity { .. })
    ));
    assert!(matches!(
        write(&mut fx, ProjectFile::About, "New\n", 1),
        Err(Error::ProjectIntegrity { .. })
    ));
    let report = fx.store.check().unwrap();
    assert_eq!(report.unknown_files, Vec::<String>::new());
    assert_eq!(report.project_files.len(), 2, "{report:?}");
    assert!(report.project_files[0].starts_with("joedocs/ABOUT.md: "));
    assert!(report.project_files[1].starts_with("joedocs/AGENTS.md: "));

    std::fs::remove_file(fx.paths.home.join("joedocs/AGENTS.md")).unwrap();
    std::fs::remove_file(fx.paths.home.join("joedocs/ABOUT.md")).unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(
        report.project_files,
        ["joedocs/AGENTS.md: missing from the vault"]
    );
}

#[test]
fn reindex_skips_project_file_commits_and_keeps_the_files() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    write(&mut fx, ProjectFile::About, "About\n", 1).unwrap();
    let report = fx.store.reindex().unwrap();
    assert_eq!((report.documents, report.skipped_commits), (1, 2));
    let files = fx.store.project_files("joedocs", None).unwrap();
    assert_eq!(files.revision, 2);
    assert_eq!(files.agents.as_deref(), Some("Rules\n"));
    assert_eq!(super::legacy_problems(&fx.store.check().unwrap()), 0);
}

#[test]
fn a_restored_backup_keeps_the_project_files() {
    let mut fx = fixture();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    write(&mut fx, ProjectFile::About, "About\n", 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("backup.tgz");
    crate::backup::create(&fx.store, &archive).unwrap();
    let paths = Paths {
        home: dir.path().join("home"),
        state_dir: dir.path().join("state"),
    };
    let extracted = crate::backup::extract(&archive, &paths.state_dir, &paths.home).unwrap();
    let restored = Store::open(
        paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
    let _ = extracted.commit();
    let files = restored.project_files("joedocs", None).unwrap();
    assert_eq!(files.revision, 2);
    assert_eq!(files.agents.as_deref(), Some("Rules\n"));
    assert_eq!(files.about.as_deref(), Some("About\n"));
    assert_eq!(restored.check().unwrap().problems(), 0);
}

#[test]
fn a_folder_with_no_registered_project_is_ignored() {
    let mut fx = fixture();
    let git = git_for(&fx.paths);
    std::fs::create_dir_all(fx.paths.home.join("ghost")).unwrap();
    std::fs::write(fx.paths.home.join("ghost/AGENTS.md"), "Boo\n").unwrap();
    git.commit(&crate::history::Commit {
        paths: vec!["ghost/AGENTS.md".into()],
        author: "someone".into(),
        at: jiff::Timestamp::UNIX_EPOCH,
        message: "Update AGENTS.md of ghost\n\nJoeDocs-Revision: 1\nJoeDocs-Client: x\n".into(),
    })
    .unwrap();
    fx.store.reindex().unwrap();
    assert!(!fx.store.project_revisions().unwrap().contains_key("ghost"));
    assert_eq!(
        fx.store.project_revisions().unwrap().get("joedocs"),
        Some(&0)
    );
    assert!(matches!(
        fx.store.project_files("ghost", None),
        Err(Error::ProjectNotFound(_))
    ));
    assert_eq!(fx.store.check().unwrap().unknown_files, ["ghost/AGENTS.md"]);
    // A registered project's revision is unaffected.
    assert_eq!(
        write(&mut fx, ProjectFile::Agents, "Rules\n", 0)
            .unwrap()
            .revision,
        1
    );
}

// ------------------------------------------------ the AGENTS.md notice (STEP-04)

#[test]
fn an_agents_change_opens_a_notice_until_it_is_reviewed() {
    let mut fx = fixture();
    fx.store.add_project("other", "OT", None).unwrap();
    assert_eq!(fx.store.agents_notices(None).unwrap(), []);
    assert_eq!(fx.store.agents_notice("joedocs").unwrap(), None);

    write(&mut fx, ProjectFile::About, "About\n", 0).unwrap();
    assert_eq!(
        fx.store.agents_notices(None).unwrap(),
        [],
        "ABOUT.md opens none"
    );

    write(&mut fx, ProjectFile::Agents, "Rules\n", 1).unwrap();
    let notice = fx.store.agents_notice("joedocs").unwrap().unwrap();
    assert_eq!(
        notice,
        AgentsNotice {
            project: "joedocs".into(),
            changed_by: "laptop".into(),
            changed_at: "2026-10-26T07:33:20Z".into(),
            revision: 2,
            reviewed: 0,
        }
    );
    assert_eq!(
        fx.store.agents_notices(None).unwrap(),
        std::slice::from_ref(&notice)
    );
    assert_eq!(
        fx.store
            .agents_notices(Some(&["other".to_owned()]))
            .unwrap(),
        []
    );

    // A review of what the user saw; an ABOUT.md change after it reopens nothing.
    fx.store.mark_agents_reviewed("joedocs", 2).unwrap();
    assert_eq!(fx.store.agents_notice("joedocs").unwrap(), None);
    write(&mut fx, ProjectFile::About, "More\n", 2).unwrap();
    assert_eq!(fx.store.agents_notice("joedocs").unwrap(), None);

    // The next AGENTS.md change reopens it, its diff from the reviewed revision.
    write(&mut fx, ProjectFile::Agents, "New rules\n", 3).unwrap();
    let reopened = fx.store.agents_notice("joedocs").unwrap().unwrap();
    assert_eq!((reopened.revision, reopened.reviewed), (4, 2));
}

#[test]
fn a_review_of_an_older_revision_leaves_a_newer_change_open() {
    let mut fx = fixture();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    write(&mut fx, ProjectFile::Agents, "Changed while you read\n", 1).unwrap();
    // The page showed revision 1; revision 2 came before the click.
    fx.store.mark_agents_reviewed("joedocs", 1).unwrap();
    let open = fx.store.agents_notice("joedocs").unwrap().unwrap();
    assert_eq!((open.revision, open.reviewed), (2, 1));
    assert!(matches!(
        fx.store.mark_agents_reviewed("joedocs", 3),
        Err(Error::Invalid {
            field: "revision",
            ..
        })
    ));
    assert!(matches!(
        fx.store.mark_agents_reviewed("nowhere", 1),
        Err(Error::ProjectNotFound(_))
    ));
    // Reviewing an earlier revision than one already reviewed never reopens.
    fx.store.mark_agents_reviewed("joedocs", 2).unwrap();
    fx.store.mark_agents_reviewed("joedocs", 1).unwrap();
    assert_eq!(fx.store.agents_notice("joedocs").unwrap(), None);
}

#[test]
fn the_reviewed_state_survives_reindex_restore_and_other_changes() {
    let mut fx = fixture();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    fx.store.mark_agents_reviewed("joedocs", 1).unwrap();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store.set_project_title("joedocs", "Renamed").unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(fx.store.agents_notice("joedocs").unwrap(), None);

    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("backup.tgz");
    crate::backup::create(&fx.store, &archive).unwrap();
    let paths = Paths {
        home: dir.path().join("home"),
        state_dir: dir.path().join("state"),
    };
    let extracted = crate::backup::extract(&archive, &paths.state_dir, &paths.home).unwrap();
    let restored = Store::open(
        paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
    let _ = extracted.commit();
    assert_eq!(restored.agents_notice("joedocs").unwrap(), None);
}

#[test]
fn a_project_file_write_moves_the_change_marker() {
    let mut fx = fixture();
    let before = fx.store.change_marker().unwrap();
    write(&mut fx, ProjectFile::Agents, "Rules\n", 0).unwrap();
    let after = fx.store.change_marker().unwrap();
    assert_ne!(after, before);
    assert_eq!(after, git_for(&fx.paths).head().unwrap());
}
