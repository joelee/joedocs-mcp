//! Converting every live single-file document to multi-file (JD-124
//! REQ-12), once, at the upgrade to 0.7.0: `serve` runs it after a backup,
//! and `joedocs document convert --all` runs it by hand. Every document
//! converted gets a `convert` revision, all in one history commit, which
//! names each by a [`CONVERTED_TRAILER`] followed by a
//! [`CONVERTED_PATH_TRAILER`] giving its new main file, so `reindex`
//! replays it. A document whose file was changed by hand, or for which
//! no folder name is free (JD-124 AMD01-REQ-02), is left as it is
//! (`joedocs check` reports it), so one such document does not stop the
//! others, or `serve`.

use std::fmt::Write as _;

use super::documents::{
    Action, FileTouch, Layout, choose_path, integrity, main_touch, read_verified, write_revision,
};
use super::folders::clean_after_move;
use super::journal::Journal;
use super::project_files::CLIENT;
use super::{Actor, Error, Store, begin_write};
use crate::db::{self, DocumentRow, FileChange, RevisionFileRow, RevisionRow};
use crate::document::front_matter;
use crate::history::Commit;

/// The trailer naming each document the conversion changed, with its new
/// revision: `JoeDocs-Converted: JD-7 3`.
pub(super) const CONVERTED_TRAILER: &str = "JoeDocs-Converted";
/// The trailer after a [`CONVERTED_TRAILER`] giving the document's new
/// main file, its vault path.
pub(super) const CONVERTED_PATH_TRAILER: &str = "JoeDocs-Converted-Path";

/// A document the conversion changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertedDocument {
    /// Its ID.
    pub document_id: String,
    /// Its new revision.
    pub revision: u64,
    /// Its new main file, a vault path.
    pub path: String,
}

/// What [`Store::convert_all`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConvertedAll {
    /// The documents converted, in document order; empty when there were
    /// none, and then nothing was written.
    pub documents: Vec<ConvertedDocument>,
    /// The single-file documents left as they were, each with why:
    /// `"JD-7 <path> (its file was changed by hand)"`, or no free folder
    /// name.
    pub skipped: Vec<String>,
}

/// What [`Store::convert_all`] would do, read without writing (JD-124
/// AMD02-REQ-03).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversionPreview {
    /// How many live single-file documents would convert.
    pub convertible: usize,
    /// The ones that would be left, as in [`ConvertedAll::skipped`].
    pub skipped: Vec<String>,
}

/// The commit subject, which is also each revision's summary.
fn subject(count: usize) -> String {
    if count == 1 {
        "Convert 1 single-file document to multi-file".to_owned()
    } else {
        format!("Convert {count} single-file documents to multi-file")
    }
}

/// One document converted, before the commit.
struct Converted {
    row: DocumentRow,
    old_path: String,
    touched: Vec<FileTouch>,
}

impl Store {
    /// Whether [`Store::convert_all`] has work to do: a live single-file
    /// document whose file was not changed by hand and for which a folder
    /// name is free.
    ///
    /// # Errors
    ///
    /// Returns storage errors.
    pub fn has_documents_to_convert(&self) -> Result<bool, Error> {
        Ok(self.conversion_preview()?.convertible > 0)
    }

    /// What [`Store::convert_all`] would do now: how many live single-file
    /// documents would convert, and which would be left and why. Nothing
    /// is written or logged.
    ///
    /// # Errors
    ///
    /// Returns storage errors.
    pub fn conversion_preview(&self) -> Result<ConversionPreview, Error> {
        let mut preview = ConversionPreview::default();
        for row in db::live_documents(&self.conn)? {
            if row.multifile {
                continue;
            }
            match prepare(&self.conn, &self.paths.home, &row)? {
                Ok(_) => preview.convertible += 1,
                Err(reason) => preview.skipped.push(skipped_entry(&row, reason)),
            }
        }
        Ok(preview)
    }

    /// Converts every live single-file document to multi-file, in one
    /// commit that raises each one's revision by one (action `convert`).
    /// The conversion is not checked against the key list (JD-124 D-07).
    /// Nothing is written when there is nothing to convert.
    ///
    /// # Errors
    ///
    /// Returns storage errors; then nothing is converted.
    pub fn convert_all(&mut self, actor: &Actor) -> Result<ConvertedAll, Error> {
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let _lock = begin_write(paths, conn, history.as_ref())?;
        let tx = conn.transaction()?;
        let mut journal = Journal::default();
        let mut converted = Vec::new();
        let mut skipped = Vec::new();
        for row in db::live_documents(&tx)? {
            if row.multifile {
                continue;
            }
            let (extra, body, folder) = match prepare(&tx, &paths.home, &row)? {
                Ok(prepared) => prepared,
                Err(reason) => {
                    tracing::warn!(
                        document = %row.id,
                        path = %row.path,
                        reason,
                        "not converted to multi-file"
                    );
                    skipped.push(skipped_entry(&row, reason));
                    continue;
                }
            };
            let (item, written) = convert_one(
                &tx,
                (&paths.home, settings, folder),
                (actor, &now),
                row,
                (&extra, &body),
            )?;
            journal = journal.then(written);
            converted.push(item);
        }
        if converted.is_empty() {
            return Ok(ConvertedAll {
                documents: Vec::new(),
                skipped,
            });
        }
        let subject = subject(converted.len());
        let mut message = format!("{subject}\n\n{CLIENT}: {}\n", actor.client());
        for item in &converted {
            let row = &item.row;
            let _ = writeln!(message, "{CONVERTED_TRAILER}: {} {}", row.id, row.revision);
            let _ = writeln!(message, "{CONVERTED_PATH_TRAILER}: {}", row.path);
        }
        let commit_id = history.commit(&Commit {
            paths: converted
                .iter()
                .flat_map(|item| [item.old_path.clone(), item.row.path.clone()])
                .collect(),
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        record(&tx, &converted, &commit_id, actor, &subject)?;
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        for item in &converted {
            clean_after_move(&paths.home, &item.old_path, Some(&item.row.path));
        }
        Ok(ConvertedAll {
            documents: converted
                .into_iter()
                .map(|item| ConvertedDocument {
                    document_id: item.row.id,
                    revision: item.row.revision,
                    path: item.row.path,
                })
                .collect(),
            skipped,
        })
    }
}

/// Writes the `convert` revision of the single-file document `row`, with
/// its front matter keys `extra` and `body`, as its folder's main file.
fn convert_one(
    tx: &db::Connection,
    (home, settings, folder): (&std::path::Path, &super::Settings, String),
    (actor, now): (&Actor, &str),
    mut row: DocumentRow,
    (extra, body): (&front_matter::Fields, &str),
) -> Result<(Converted, Journal), Error> {
    let old_path = row.path.clone();
    row.path = folder;
    row.multifile = true;
    row.revision += 1;
    row.main_revision = row.revision;
    now.clone_into(&mut row.updated_at);
    actor.name().clone_into(&mut row.updated_by);
    actor.client().clone_into(&mut row.client);
    let (row, _, journal) = write_revision(
        tx,
        home,
        settings,
        row,
        extra,
        body,
        Some(&old_path),
        actor.key_id(),
    )?;
    // Its file history covers the revisions before it became multi-file,
    // as `Store::convert` records it.
    let mut earlier = db::list_revisions(tx, &row.id, 0, row.revision)?;
    earlier.reverse();
    for change in super::files::backfill_main(&earlier) {
        db::insert_revision_file(tx, &change)?;
    }
    let touched = main_touch(&row, FileChange::Added);
    Ok((
        Converted {
            row,
            old_path,
            touched,
        },
        journal,
    ))
}

/// How a document left as single-file is listed: `JD-7 <path> (<reason>)`.
fn skipped_entry(row: &DocumentRow, reason: &str) -> String {
    format!("{} {} ({reason})", row.id, row.path)
}

/// What converting the single-file document `row` needs: its front matter
/// keys, its body and its folder's main file. `Ok(Err(reason))` when it is
/// left as it is: its file was changed by hand, or no folder name is free.
/// Nothing is written, so a skipped document leaves nothing in the commit
/// (JD-124 AMD01-REQ-02); the caller logs it.
fn prepare(
    tx: &db::Connection,
    home: &std::path::Path,
    row: &DocumentRow,
) -> Result<Result<(front_matter::Fields, String, String), &'static str>, Error> {
    let parsed = read_verified(home, row).and_then(|text| {
        front_matter::parse(&text)
            .map(|parsed| {
                (
                    super::legacy_keys::of_main(row, &parsed.fields).is_empty(),
                    front_matter::extras(&parsed.fields),
                    parsed.body.to_owned(),
                )
            })
            .map_err(|_| integrity(row))
    });
    let (extra, body) = match parsed {
        Ok((false, _, _)) => {
            return Ok(Err(
                "it holds a key from before JoeDocs 0.7.1: run `joedocs front-matter check --fix` first",
            ));
        }
        Ok((true, extra, body)) => (extra, body),
        Err(Error::Integrity { .. }) => return Ok(Err("its file was changed by hand")),
        Err(error) => return Err(error),
    };
    match folder_for(tx, home, row) {
        Ok(folder) => Ok(Ok((extra, body, folder))),
        Err(Error::AlreadyExists(_)) => {
            Ok(Err("no free folder name: rename it, then convert again"))
        }
        Err(error) => Err(error),
    }
}

/// Where the single-file document `row`'s main file goes as a folder, as
/// `choose_path` picks it; [`Error::AlreadyExists`] when no name is free.
fn folder_for(
    conn: &db::Connection,
    home: &std::path::Path,
    row: &DocumentRow,
) -> Result<String, Error> {
    choose_path(
        conn,
        home,
        &row.project,
        &row.doc_type,
        &row.title,
        &row.id,
        None,
        &Layout::Folder(&[]),
    )
}

/// Records the `convert` revision of each document converted, in commit
/// `commit_id`.
fn record(
    conn: &db::Connection,
    converted: &[Converted],
    commit_id: &str,
    actor: &Actor,
    subject: &str,
) -> Result<(), Error> {
    for item in converted {
        let row = &item.row;
        db::insert_revision(
            conn,
            &RevisionRow {
                document_id: row.id.clone(),
                revision: row.revision,
                commit_id: commit_id.to_owned(),
                path: row.path.clone(),
                action: Action::Convert.name().to_owned(),
                author: actor.name().to_owned(),
                client: actor.client().to_owned(),
                summary: subject.to_owned(),
                created_at: row.updated_at.clone(),
            },
        )?;
        for touch in &item.touched {
            db::insert_revision_file(
                conn,
                &RevisionFileRow {
                    document_id: row.id.clone(),
                    revision: row.revision,
                    path: touch.path.clone(),
                    main: touch.main,
                    change: touch.change,
                    from_path: None,
                },
            )?;
        }
    }
    Ok(())
}
