//! Administrator commands run on the server host: `init`, `project`, `key`,
//! `reindex`, `archive`, `check` and `get`.
//!
//! Each command calls the [`Store`] and writes a plain-text report.

use std::io::Write;
use std::path::Path;

use secrecy::{ExposeSecret as _, SecretString};

use crate::Error;
use crate::auth::{Grant, RandomSource};
use crate::cli::{
    AdminTokenCommand, ArchiveCommand, CommentCommand, DocumentCommand, FrontMatterCommand,
    KeyCommand, ProjectCommand, UserCommand,
};
use crate::db::{AdminTokenRow, KeyRow};
use crate::store::{
    self, Actor, CheckReport, InitOutcome, KeyChange, KeyFix, MoveOptions, Paths, Reindexed,
    Relinked, Roles, Store,
};

/// The author recorded for changes made with admin commands.
pub const ADMIN_AUTHOR: &str = "admin";

/// The client recorded for changes made with admin commands.
pub const ADMIN_CLIENT: &str = "joedocs-cli";

/// Reports what `joedocs init` did.
///
/// # Errors
///
/// Returns [`Error::Output`] when writing fails.
pub fn report_init(paths: &Paths, outcome: InitOutcome, out: &mut dyn Write) -> Result<(), Error> {
    let headline = match outcome {
        InitOutcome::Created => "Initialised JoeDocs.",
        InitOutcome::AlreadyInitialised => {
            "Already initialised; the database schema is up to date."
        }
    };
    writeln!(out, "{headline}")?;
    writeln!(out, "  vault: {}", paths.home.display())?;
    writeln!(out, "  state: {}", paths.state_dir.display())?;
    if outcome == InitOutcome::Created {
        writeln!(out, "Next: joedocs project add <name> --key <KEY>")?;
    }
    Ok(())
}

/// Runs `joedocs reindex`: rebuilds the index from the history and
/// reports what it found.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn reindex(store: &mut Store, out: &mut dyn Write) -> Result<(), Error> {
    let report = store.reindex()?;
    report_reindex(&report, out)
}

/// Writes a [`Reindexed`] report.
///
/// # Errors
///
/// Returns [`Error::Output`] when writing fails.
pub fn report_reindex(report: &Reindexed, out: &mut dyn Write) -> Result<(), Error> {
    writeln!(
        out,
        "Rebuilt the index from the history: {} documents ({} archived), {} revisions.",
        report.documents + report.archived,
        report.archived,
        report.revisions
    )?;
    for (name, key) in &report.projects_created {
        writeln!(
            out,
            "Recreated project {name} (key {key}), which was missing from the database; \
             its title is its name."
        )?;
    }
    if report.skipped_commits > 0 {
        writeln!(
            out,
            "Ignored {} history commits without JoeDocs trailers.",
            report.skipped_commits
        )?;
    }
    if !report.drifted.is_empty() {
        writeln!(
            out,
            "Warning: these vault files differ from the history, so writes to them are refused:"
        )?;
        for (id, path) in &report.drifted {
            writeln!(out, "  {id}  {path}")?;
        }
    }
    Ok(())
}

/// Runs an `archive` subcommand.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn archive(
    store: &mut Store,
    command: &ArchiveCommand,
    out: &mut dyn Write,
) -> Result<(), Error> {
    match command {
        ArchiveCommand::List { project, doc_type } => {
            archive_list(store, (project.as_deref(), doc_type.as_deref()), None, out)?;
        }
        ArchiveCommand::Restore { document_id } => {
            let actor = Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT);
            let restored = store.unarchive(&actor, document_id)?;
            writeln!(
                out,
                "Restored {} at revision {}: {}",
                restored.id, restored.revision, restored.path
            )?;
            for warning in &restored.warnings {
                writeln!(out, "Warning: {warning}")?;
            }
        }
    }
    Ok(())
}

/// Lists the archived documents, of `project` and `doc_type` when given,
/// and of `visible` projects only when given (JD-148 REQ-03).
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn archive_list(
    store: &Store,
    (project, doc_type): (Option<&str>, Option<&str>),
    visible: Option<&std::collections::BTreeSet<String>>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let archived: Vec<_> = store
        .archived(project, doc_type)?
        .into_iter()
        .filter(|a| visible.is_none_or(|v| v.contains(&a.document.project)))
        .collect();
    if archived.is_empty() {
        writeln!(out, "No archived documents.")?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = archived
        .into_iter()
        .map(|a| {
            vec![
                a.document.id,
                a.document.project,
                a.document.doc_type,
                a.document.title,
                a.archived_at,
                a.archived_by,
                a.reason,
            ]
        })
        .collect();
    write_table(
        out,
        &["ID", "PROJECT", "TYPE", "TITLE", "ARCHIVED", "BY", "REASON"],
        &rows,
    )
}

/// Runs `joedocs comment`, as the administrator.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn comment(
    store: &mut Store,
    command: &CommentCommand,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let actor = Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT);
    match command {
        CommentCommand::Remove { comment_id, reason } => {
            let removed = store.remove_comment(&actor, comment_id, reason)?;
            writeln!(
                out,
                "Removed comment {} of {}: {}",
                removed.comment_id,
                removed.document_id,
                reason.trim()
            )?;
        }
        CommentCommand::Restore { comment_id } => {
            let restored = store.restore_comment(&actor, comment_id)?;
            writeln!(
                out,
                "Restored comment {} of {}",
                restored.comment_id, restored.document_id
            )?;
        }
    }
    Ok(())
}

/// Runs `joedocs admin-token`.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn admin_token(
    store: &mut Store,
    command: &AdminTokenCommand,
    random: &dyn RandomSource,
    out: &mut dyn Write,
) -> Result<(), Error> {
    match command {
        AdminTokenCommand::Create { name } => {
            let created = store.create_admin_token(name, random)?;
            writeln!(out, "Created admin token {name}.")?;
            writeln!(
                out,
                "Add it to Google Authenticator (or another TOTP app) with this secret:"
            )?;
            writeln!(out, "  {}", created.totp_secret.expose_secret())?;
            writeln!(
                out,
                "or this URI (pipe it to `qrencode -t ansiutf8` for a QR code):"
            )?;
            writeln!(out, "  {}", created.uri.expose_secret())?;
            writeln!(
                out,
                "The admin token follows, shown once. Keep it in a password manager; on the client, export JOEDOCS_ADMIN_TOKEN with it."
            )?;
            writeln!(out, "{}", created.token.expose_secret())?;
        }
        AdminTokenCommand::List => {
            let tokens = store.admin_tokens()?;
            if tokens.is_empty() {
                writeln!(out, "No admin tokens.")?;
                return Ok(());
            }
            let now = store.now();
            let rows: Vec<Vec<String>> = tokens.iter().map(|t| admin_token_row(t, &now)).collect();
            write_table(out, &["NAME", "CREATED", "LAST USED", "STATE"], &rows)?;
        }
        AdminTokenCommand::Revoke { name } => {
            let row = store.revoke_admin_token(name)?;
            writeln!(
                out,
                "Revoked admin token {name} and ended its sessions ({}).",
                row.revoked_at.unwrap_or_default()
            )?;
        }
    }
    Ok(())
}

/// A new one-time password and its PHC string, made before the store is
/// written to (hashing must never run under the server's store lock).
pub type Prepared = (SecretString, String);

/// Whether `command` gives out a new one-time password.
#[must_use]
pub fn needs_password(command: &UserCommand) -> bool {
    matches!(
        command,
        UserCommand::Create { .. }
            | UserCommand::ResetPassword { .. }
            | UserCommand::ResetTotp { .. }
    )
}

/// A new one-time password, hashed.
///
/// # Errors
///
/// Returns random and hashing errors.
pub fn prepare_password(random: &dyn RandomSource) -> Result<Prepared, store::Error> {
    let password = crate::password::initial_password(random)?;
    let hash = crate::password::hash(&password, random)?;
    Ok((password, hash))
}

/// Runs a `user` subcommand on the local store. New one-time passwords are
/// hashed before the store is written to, and printed alone on the last
/// line.
///
/// # Errors
///
/// Returns store, random, hashing and output errors.
pub fn user(
    store: &mut Store,
    command: &UserCommand,
    random: &dyn RandomSource,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let prepared = if needs_password(command) {
        Some(prepare_password(random)?)
    } else {
        None
    };
    user_prepared(store, command, prepared, random, out)
}

/// Runs a `user` subcommand with its one-time password already made (see
/// [`prepare_password`]), as the admin API does after hashing it without
/// the store lock.
///
/// # Errors
///
/// Returns store and output errors, and [`Error::Store`] when a password
/// is needed but none was prepared.
pub fn user_prepared(
    store: &mut Store,
    command: &UserCommand,
    mut prepared: Option<Prepared>,
    random: &dyn RandomSource,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let mut fresh = || -> Result<Prepared, Error> {
        prepared
            .take()
            .ok_or_else(|| store::Error::Hashing("no one-time password was prepared".into()).into())
    };
    match command {
        UserCommand::Create { name, role } => {
            let (password, hash) = fresh()?;
            // `admin` unless named, so the first user and existing scripts
            // keep working (JD-148 D-02).
            let role = role.unwrap_or(store::GlobalRole::Admin);
            let created = store.create_user_as(name, role, &hash, random)?;
            writeln!(out, "Created user {name}.")?;
            write_one_time(
                out,
                name,
                &created.until,
                &password,
                "set up an authenticator and choose their own password",
            )?;
        }
        UserCommand::List => user_list(store, out)?,
        UserCommand::Role { name, role } => {
            let set = store.set_user_role(name, *role)?;
            writeln!(out, "{}", role_set_message(name, &set))?;
        }
        UserCommand::Email { name, email, .. } => {
            // Clap requires one of EMAIL and --clear, never both.
            let row = store.set_user_email(name, email.as_deref())?;
            match row.email {
                Some(email) => writeln!(out, "Set the email of {name} to {email}.")?,
                None => writeln!(out, "Cleared the email of {name}.")?,
            }
        }
        UserCommand::Disable { name } => {
            store.disable_user(name)?;
            writeln!(
                out,
                "Disabled user {name}: sign-in is refused, and their sessions and devices have ended."
            )?;
        }
        UserCommand::Enable { name } => {
            store.enable_user(name)?;
            writeln!(out, "Enabled user {name}; they sign in again.")?;
        }
        UserCommand::Unlock { name } => {
            store.unlock_user(name)?;
            writeln!(out, "Cleared the sign-in lock on {name}.")?;
        }
        UserCommand::ResetPassword { name } => {
            let (password, hash) = fresh()?;
            let reset = store.reset_password(name, &hash)?;
            writeln!(
                out,
                "Reset the password of {name} and ended their sessions and devices; their authenticator is kept."
            )?;
            write_one_time(
                out,
                name,
                &reset.until,
                &password,
                "choose their own password",
            )?;
        }
        UserCommand::ResetTotp { name } => {
            let (password, hash) = fresh()?;
            let reset = store.reset_totp(name, &hash)?;
            writeln!(
                out,
                "Cleared the authenticator of {name} and ended their sessions and devices."
            )?;
            write_one_time(
                out,
                name,
                &reset.until,
                &password,
                "set up a new authenticator and choose their own password",
            )?;
        }
        UserCommand::Remove { name } => {
            store.remove_user(name)?;
            writeln!(
                out,
                "Removed user {name}; their sessions and devices have ended, and the name stays taken."
            )?;
        }
    }
    Ok(())
}

fn write_one_time(
    out: &mut dyn Write,
    name: &str,
    until: &str,
    password: &SecretString,
    next: &str,
) -> Result<(), Error> {
    writeln!(
        out,
        "Give {name} the one-time password below; it works for {} hours, until {until}. At the first sign-in (`joedocs auth login --user {name}`, or the web interface) they {next}.",
        store::INITIAL_PASSWORD_HOURS,
    )?;
    writeln!(out, "{}", password.expose_secret())?;
    Ok(())
}

fn user_list(store: &Store, out: &mut dyn Write) -> Result<(), Error> {
    let users = store.users()?;
    if users.is_empty() {
        writeln!(out, "No users.")?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = users
        .iter()
        .map(|u| {
            let state = match &u.state {
                store::UserState::SetupPending { until } => format!("setup-pending until {until}"),
                store::UserState::SetupExpired => "setup-expired (reset the password)".to_owned(),
                store::UserState::Active => "active".to_owned(),
                store::UserState::SignInLocked { until } => format!("sign-in locked until {until}"),
                store::UserState::Disabled => "disabled".to_owned(),
                store::UserState::Removed { at } => format!("removed {at}"),
            };
            vec![
                u.row.name.clone(),
                state,
                u.row
                    .totp_enrolled_at
                    .clone()
                    .unwrap_or_else(|| "-".to_owned()),
                u.row
                    .last_login_at
                    .clone()
                    .unwrap_or_else(|| "never".to_owned()),
                u.devices.to_string(),
                u.row.created_at.clone(),
                u.row.role.to_string(),
                u.row.email.clone().unwrap_or_else(|| "-".to_owned()),
            ]
        })
        .collect();
    // New columns go last, so scripts reading the earlier ones keep
    // working: ROLE (JD-148 REQ-09), then EMAIL (AMD01-D-07).
    write_table(
        out,
        &[
            "NAME",
            "STATE",
            "TOTP",
            "LAST LOGIN",
            "DEVICES",
            "CREATED",
            "ROLE",
            "EMAIL",
        ],
        &rows,
    )?;
    Ok(())
}

/// Writes a user's devices as a table, marking `current` (the device
/// asking). Shared by `joedocs auth devices` and the admin API.
///
/// # Errors
///
/// Returns [`Error::Output`] when writing fails.
pub fn write_devices(
    out: &mut dyn Write,
    devices: &[crate::db::DeviceRow],
    current: Option<&str>,
) -> Result<(), Error> {
    let live: Vec<&crate::db::DeviceRow> =
        devices.iter().filter(|d| d.revoked_at.is_none()).collect();
    if live.is_empty() {
        writeln!(out, "No devices.")?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = live
        .iter()
        .map(|d| {
            let name = if current == Some(d.id.as_str()) {
                format!("{} (this one)", d.name)
            } else {
                d.name.clone()
            };
            vec![
                name,
                d.created_at.clone(),
                d.last_used_at.clone().unwrap_or_else(|| "never".to_owned()),
            ]
        })
        .collect();
    write_table(out, &["NAME", "CREATED", "LAST USED"], &rows)?;
    Ok(())
}

fn admin_token_row(token: &AdminTokenRow, now: &str) -> Vec<String> {
    let state = match (&token.revoked_at, &token.locked_until) {
        (Some(at), _) => format!("revoked {at}"),
        (None, Some(until)) if until.as_str() > now => format!("locked until {until}"),
        _ => "active".to_owned(),
    };
    vec![
        token.name.clone(),
        token.created_at.clone(),
        token
            .last_used_at
            .clone()
            .unwrap_or_else(|| "never".to_owned()),
        state,
    ]
}

/// Reports what `joedocs backup` wrote.
///
/// # Errors
///
/// Returns [`Error::Output`] when writing fails.
pub fn report_backup(
    file: &Path,
    created: &crate::backup::Created,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let count = created.manifest.documents;
    let noun = if count == 1 { "document" } else { "documents" };
    writeln!(
        out,
        "Backed up {count} {noun} to {} ({}).",
        file.display(),
        crate::status::human(created.bytes)
    )?;
    for link in &created.skipped_links {
        writeln!(out, "  skipped the symlink {link} in the vault")?;
    }
    writeln!(out, "The file holds API key hashes: keep it private.")?;
    Ok(())
}

/// Reports what `joedocs backup --restore` restored, and the settings to
/// use when it was restored somewhere other than the configured paths.
///
/// # Errors
///
/// Returns [`Error::Output`] when writing fails.
pub fn report_restore(
    manifest: &crate::backup::Manifest,
    restored: &Paths,
    configured: &Paths,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let count = manifest.documents;
    let noun = if count == 1 { "document" } else { "documents" };
    writeln!(
        out,
        "Restored {count} {noun} from a JoeDocs {} backup taken {}.",
        manifest.joedocs_version, manifest.created_at
    )?;
    writeln!(out, "  vault: {}", restored.home.display())?;
    writeln!(out, "  state: {}", restored.state_dir.display())?;
    if restored.home != configured.home || restored.state_dir != configured.state_dir {
        writeln!(
            out,
            "The configuration points elsewhere. To use the restored store, set:"
        )?;
        writeln!(out, "  [storage]")?;
        writeln!(out, "  home = {:?}", restored.home.display().to_string())?;
        writeln!(
            out,
            "  state_dir = {:?}",
            restored.state_dir.display().to_string()
        )?;
    }
    Ok(())
}

/// Which part of a document `joedocs get` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Front matter and body, exactly as stored.
    Whole,
    /// The body only.
    Body,
    /// The front matter YAML only, without the `---` lines.
    FrontMatter,
}

impl Part {
    /// The part `--content-only` and `--front-matter-only` select.
    #[must_use]
    pub fn new(content_only: bool, front_matter_only: bool) -> Self {
        if content_only {
            Self::Body
        } else if front_matter_only {
            Self::FrontMatter
        } else {
            Self::Whole
        }
    }
}

/// The whole Markdown of a document, or of one of its revisions.
///
/// # Errors
///
/// Returns [`Error::Archived`] for an archived document, and store errors.
pub fn fetch(store: &Store, id: &str, version: Option<u64>) -> Result<String, Error> {
    match store.get(id, version) {
        Ok(fetched) => Ok(fetched.markdown),
        Err(crate::store::Error::Archived(id)) => Err(Error::Archived(id)),
        Err(error) => Err(error.into()),
    }
}

/// One file of a multi-file document, as `joedocs get` lists it after the
/// main file (and as the admin API sends it).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ListedFile {
    /// Path inside the document's folder, without `.md`.
    pub file: String,
    /// The document revision at which it last changed.
    pub revision: u64,
    /// When it last changed.
    pub updated: String,
}

/// The files of document `id` besides its main file, at `version`; `None`
/// for a single-file document.
///
/// # Errors
///
/// Returns [`Error::Archived`] for an archived document, and store errors.
pub fn other_files(
    store: &Store,
    id: &str,
    version: Option<u64>,
) -> Result<Option<Vec<ListedFile>>, Error> {
    let info = store.document_info(id).map_err(archived)?;
    if !info.multifile {
        return Ok(None);
    }
    let files = store
        .list_files(id, version)
        .map_err(archived)?
        .into_iter()
        .filter(|f| !f.main)
        .map(|f| ListedFile {
            file: f.file,
            revision: f.revision,
            updated: f.updated,
        })
        .collect();
    Ok(Some(files))
}

fn archived(error: crate::store::Error) -> Error {
    match error {
        crate::store::Error::Archived(id) => Error::Archived(id),
        other => other.into(),
    }
}

/// Writes the list of a multi-file document's other files, after its main
/// file, under a separating line.
///
/// # Errors
///
/// Returns [`Error::Output`].
pub fn write_file_list(id: &str, files: &[ListedFile], out: &mut dyn Write) -> Result<(), Error> {
    writeln!(out, "\n--- Other files of {id} ---")?;
    if files.is_empty() {
        writeln!(out, "No other files.")?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = files
        .iter()
        .map(|f| vec![f.file.clone(), f.revision.to_string(), f.updated.clone()])
        .collect();
    write_table(out, &["FILE", "REVISION", "UPDATED"], &rows)
}

/// The whole Markdown of one file of a multi-file document, or of one of
/// its revisions.
///
/// # Errors
///
/// Returns [`Error::Archived`] for an archived document, and store errors.
pub fn fetch_file(
    store: &Store,
    id: &str,
    file: &str,
    version: Option<u64>,
) -> Result<String, Error> {
    Ok(store
        .get_file(id, file, version)
        .map_err(archived)?
        .markdown)
}

/// A gzip tar of every file of multi-file document `id` at `version` (the
/// latest when `None`), with paths relative to its folder.
///
/// # Errors
///
/// Returns a store [`crate::store::Error::Invalid`] for a single-file
/// document, [`Error::Archived`], and store errors.
pub fn folder_archive(store: &Store, id: &str, version: Option<u64>) -> Result<Vec<u8>, Error> {
    let info = store.document_info(id).map_err(archived)?;
    if !info.multifile {
        return Err(crate::store::Error::invalid(
            "archive",
            format!("{} is a single-file document; use -f to save it", info.id),
        )
        .into());
    }
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(encoder);
    for file in store.list_files(id, version).map_err(archived)? {
        let markdown = if file.main {
            store.get(id, version).map_err(archived)?.markdown
        } else {
            fetch_file(store, id, &file.file, version)?
        };
        let mut header = tar::Header::new_gnu();
        header.set_size(markdown.len() as u64);
        header.set_mode(0o644);
        let at = file
            .updated
            .parse::<jiff::Timestamp>()
            .map_or(0, |t| u64::try_from(t.as_second()).unwrap_or(0));
        header.set_mtime(at);
        header.set_cksum();
        tar.append_data(
            &mut header,
            format!("{}.md", file.file),
            markdown.as_bytes(),
        )
        .map_err(Error::Output)?;
    }
    let encoder = tar.into_inner().map_err(Error::Output)?;
    encoder.finish().map_err(Error::Output)
}

/// Checks that `bytes` is a gzip tar, as [`folder_archive`] writes.
///
/// # Errors
///
/// Returns a description of what is wrong.
pub fn check_folder_archive(bytes: &[u8]) -> Result<(), String> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let entries = archive.entries().map_err(|e| e.to_string())?;
    for entry in entries {
        entry.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Writes `part` of `markdown` to `file` (replacing it atomically) or, when
/// there is no file, to `out`.
///
/// # Errors
///
/// Returns [`Error::Write`] when writing `file` fails, [`Error::Output`]
/// when writing to `out` fails, and a store integrity error when the stored
/// text has no front matter block.
pub fn write_document(
    markdown: &str,
    part: Part,
    file: Option<&Path>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let text = match part {
        Part::Whole => markdown,
        Part::Body | Part::FrontMatter => {
            let (yaml, body) = crate::document::front_matter::split(markdown)
                .map_err(|e| crate::store::Error::invalid("document", e.to_string()))?;
            if part == Part::Body { body } else { yaml }
        }
    };
    match file {
        Some(path) => write_file(path, text.as_bytes())?,
        None => out.write_all(text.as_bytes())?,
    }
    Ok(())
}

/// `joedocs document convert --all`: the upgrade conversion, by hand.
fn convert_all(store: &mut Store, out: &mut dyn Write) -> Result<(), Error> {
    let (backup, converted) = match convert_all_after_backup(store)? {
        ConvertAll::Nothing => {
            writeln!(out, "No single-file documents to convert.")?;
            return Ok(());
        }
        ConvertAll::Blocked(skipped) => {
            writeln!(
                out,
                "No single-file documents could be converted. Left as single-file documents (see `joedocs check`):"
            )?;
            for entry in &skipped {
                writeln!(out, "  {entry}")?;
            }
            return Ok(());
        }
        ConvertAll::Converted { backup, converted } => (backup, converted),
    };
    writeln!(out, "Backed up the store to {}", backup.display())?;
    let count = converted.documents.len();
    let noun = if count == 1 { "document" } else { "documents" };
    writeln!(
        out,
        "Converted {count} single-file {noun} to multi-file in one commit:"
    )?;
    for document in &converted.documents {
        writeln!(
            out,
            "  {} revision {} {}",
            document.document_id, document.revision, document.path
        )?;
    }
    if !converted.skipped.is_empty() {
        writeln!(out, "Left as single-file documents (see `joedocs check`):")?;
        for skipped in &converted.skipped {
            writeln!(out, "  {skipped}")?;
        }
    }
    Ok(())
}

/// What [`convert_all_after_backup`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertAll {
    /// No live single-file document: nothing written.
    Nothing,
    /// Live single-file documents, none of which can be converted, each
    /// with why (as [`store::ConvertedAll::skipped`]): nothing written, no
    /// backup (JD-124 AMD02-REQ-03).
    Blocked(Vec<String>),
    /// The store was backed up to `backup`, then converted.
    Converted {
        /// The backup written first.
        backup: std::path::PathBuf,
        /// What the conversion did.
        converted: store::ConvertedAll,
    },
}

/// When a live single-file document can be converted (JD-124 D-05): backs
/// the store up to `<state_dir>/backups/before-0.7.0-convert-<UTC
/// time>.tgz` (`0600`, the `joedocs backup` format), then converts every
/// one in one commit. When none can be, no backup is written, and the
/// ones left are returned.
///
/// # Errors
///
/// Returns [`Error::ConvertBackup`] when the backup cannot be written
/// (nothing is converted), and store errors.
pub fn convert_all_after_backup(store: &mut Store) -> Result<ConvertAll, Error> {
    use std::os::unix::fs::DirBuilderExt as _;
    let preview = store.conversion_preview()?;
    if preview.convertible == 0 {
        return Ok(if preview.skipped.is_empty() {
            ConvertAll::Nothing
        } else {
            ConvertAll::Blocked(preview.skipped)
        });
    }
    let dir = store.paths().state_dir.join("backups");
    let stamp: String = store
        .now()
        .chars()
        .filter(|c| *c != '-' && *c != ':')
        .collect();
    let path = dir.join(format!("before-0.7.0-convert-{stamp}.tgz"));
    let failed = |source| Error::ConvertBackup {
        path: path.clone(),
        source,
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|source| {
            failed(crate::backup::Error::Io {
                action: "create",
                path: dir.clone(),
                source,
            })
        })?;
    crate::backup::create(store, &path).map_err(failed)?;
    let converted = store.convert_all(&Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT))?;
    Ok(ConvertAll::Converted {
        backup: path,
        converted,
    })
}

/// The line that says whose links `document move-file --rewrite-links`
/// changed.
fn rewritten_links(relinked: &[Relinked]) -> String {
    if relinked.is_empty() {
        return "No links to it were found".to_owned();
    }
    let documents: Vec<String> = relinked
        .iter()
        .map(|r| format!("{} (now revision {})", r.document_id, r.revision))
        .collect();
    format!("Rewrote the links to it in {}", documents.join(", "))
}

/// Runs a `joedocs document` command and writes its report. `person` is
/// the roles of who sent it over the admin API, for a move to check the
/// document the file joins; `None` on the server's own command line.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn document(
    store: &mut Store,
    command: &DocumentCommand,
    person: Option<&Roles>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let actor = Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT);
    match command {
        DocumentCommand::Convert { all: true, .. } => convert_all(store, out)?,
        DocumentCommand::Convert { document_id, .. } => {
            let converted = store.convert(&actor, document_id.as_deref().unwrap_or_default())?;
            writeln!(
                out,
                "Converted {} to a multi-file document at revision {}: {}",
                converted.id, converted.revision, converted.path
            )?;
        }
        DocumentCommand::MoveFile {
            document_id,
            file,
            to,
            as_file,
            rewrite_links,
        } => {
            let options = MoveOptions {
                rewrite_links: *rewrite_links,
                mover: person,
            };
            let new = as_file.as_deref();
            let moved = store.move_file_with(&actor, document_id, file, to, new, options)?;
            writeln!(
                out,
                "Moved {file} from {} (now revision {}) to {} (now revision {}) as {}: {}",
                moved.source,
                moved.source_revision,
                moved.target,
                moved.target_revision,
                moved.file,
                moved.path
            )?;
            if *rewrite_links {
                writeln!(out, "{}", rewritten_links(&moved.relinked))?;
            }
        }
        DocumentCommand::RestoreFile {
            document_id,
            file,
            version,
        } => {
            let restored = store.restore_file(&actor, document_id, file, *version)?;
            writeln!(
                out,
                "Restored {} of {} as it was at revision {version}, now revision {}: {}",
                restored.file.unwrap_or_default(),
                restored.id,
                restored.revision,
                restored.path
            )?;
        }
    }
    Ok(())
}

/// [`write_atomically`] for a file the user named, such as `get -f PATH`.
///
/// # Errors
///
/// Returns [`Error::Write`], which names `path`, when writing fails.
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    write_atomically(path, bytes).map_err(|source| Error::Write {
        path: path.to_path_buf(),
        source,
    })
}

/// Writes `bytes` to `path` through a temporary file in the same directory,
/// renamed into place, so readers never see a partial file. The temporary
/// file has a random name and is created exclusively (an existing file or
/// symlink there is never opened or followed). `path` keeps its mode when it
/// exists; a new file is `0600`.
///
/// # Errors
///
/// Returns the I/O error, after removing the temporary file.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|e| std::io::Error::other(e.to_string()))?;
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let name = path.file_name().map_or_else(
        || "joedocs".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let temp = dir.join(format!(".{name}.{}.tmp", crate::auth::hex(&random)));
    write_via(path, bytes, &temp)
}

/// [`write_atomically`] through the temporary file `temp`.
fn write_via(path: &Path, bytes: &[u8], temp: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mode = std::fs::metadata(path).map_or(0o600, |m| m.permissions().mode() & 0o777);
    // `create_new` is O_CREAT|O_EXCL: it fails on any existing entry,
    // including a symlink, without following it. Nothing to clean up then.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temp)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.set_permissions(std::fs::Permissions::from_mode(mode)))
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            std::fs::rename(temp, path)
        });
    if written.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    written
}

/// Runs `joedocs check` and writes its report: the configuration
/// warnings (`config_warnings`, as `key: message`), then the store's
/// problems. Each warning counts as a problem.
///
/// # Errors
///
/// Returns [`Error::Problems`] when it finds any, store errors, and
/// [`Error::Output`].
pub fn check(
    store: &Store,
    config_warnings: &[String],
    start: &StartProblems,
    out: &mut dyn Write,
) -> Result<(), Error> {
    check_report(store.paths(), &store.check()?, config_warnings, start, out)
}

/// What stops the server starting, for `check`: one line each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartProblems {
    /// The web interface's themes' ([`crate::web::themes::problems`]).
    pub themes: Vec<String>,
    /// The skills' ([`crate::skills::problems`]).
    pub skills: Vec<String>,
}

/// [`check`] after `joedocs backup --restore`: single-file documents are
/// not problems there, since a backup from before 0.7.0 has them and
/// `serve` converts them when it starts (JD-124 D-05), and neither is front
/// matter the key list reports, which such a backup almost always has
/// (AMD01-REQ-04); each is counted in a note instead, and `check` still
/// lists them.
///
/// # Errors
///
/// As [`check`].
pub fn check_restored(
    store: &Store,
    config_warnings: &[String],
    out: &mut dyn Write,
) -> Result<(), Error> {
    let mut report = store.check()?;
    let single = std::mem::take(&mut report.single_file).len();
    if single > 0 {
        let noun = if single == 1 { "document" } else { "documents" };
        writeln!(
            out,
            "The backup has {single} single-file {noun} from before 0.7.0: `serve` backs the store up, then converts them to multi-file, when it starts."
        )?;
    }
    let keys = std::mem::take(&mut report.key_problems).len();
    if keys > 0 {
        let (noun, them) = if keys == 1 {
            ("problem", "it")
        } else {
            ("problems", "them")
        };
        writeln!(
            out,
            "The backup has {keys} front matter {noun} the key list of 0.7.0 reports: run `joedocs check` to list {them}, and `joedocs front-matter rename` to fix old names."
        )?;
    }
    check_report(
        store.paths(),
        &report,
        config_warnings,
        &StartProblems::default(),
        out,
    )
}

fn check_report(
    paths: &Paths,
    report: &CheckReport,
    config_warnings: &[String],
    start: &StartProblems,
    out: &mut dyn Write,
) -> Result<(), Error> {
    if !start.themes.is_empty() {
        writeln!(out, "Theme problems (the server does not start):")?;
        for problem in &start.themes {
            writeln!(out, "  {problem}")?;
        }
    }
    if !start.skills.is_empty() {
        writeln!(out, "Skill problems (the server does not start):")?;
        for problem in &start.skills {
            writeln!(out, "  {problem}")?;
        }
    }
    if !config_warnings.is_empty() {
        writeln!(out, "Configuration warnings (the server still starts):")?;
        for warning in config_warnings {
            writeln!(out, "  {warning}")?;
        }
    }
    let problems =
        report.problems() + config_warnings.len() + start.themes.len() + start.skills.len();
    if report.problems() > 0 || problems == 0 {
        report_check(report, paths, out)?;
    } else {
        // A clean store's notes still belong beside the run's other
        // problems (JD-154 R2-LOW-02).
        report_notes(report, out)?;
    }
    match problems {
        0 => Ok(()),
        count => Err(Error::Problems(count)),
    }
}

pub(crate) fn report_check(
    report: &CheckReport,
    paths: &Paths,
    out: &mut dyn Write,
) -> Result<(), Error> {
    if report.index_behind {
        writeln!(
            out,
            "The index is behind the history: run `joedocs reindex` (serve also rebuilds it on start)."
        )?;
    }
    if !report.drifted.is_empty() {
        writeln!(
            out,
            "Vault files that are missing or differ from the history (writes to them are refused):"
        )?;
        for (id, path) in &report.drifted {
            writeln!(out, "  {id}  {path}")?;
        }
        writeln!(
            out,
            "  To discard the change, restore the committed file:\n    \
             git --git-dir '{}' --work-tree '{}' restore --source=HEAD -- '<path>'\n  \
             To keep it, copy the file aside, restore it, then send the content with update_document.",
            paths.git_dir().display(),
            paths.home.display()
        )?;
    }
    if !report.unknown_files.is_empty() {
        writeln!(
            out,
            "Vault files that belong to no document (move them out of the vault):"
        )?;
        for path in &report.unknown_files {
            writeln!(out, "  {path}")?;
        }
    }
    if !report.project_files.is_empty() {
        writeln!(
            out,
            "Project files (AGENTS.md, ABOUT.md, .joedocs.toml) that are missing, differ from the history or were not written through JoeDocs (writes to them are refused):"
        )?;
        for problem in &report.project_files {
            writeln!(out, "  {problem}")?;
        }
        writeln!(
            out,
            "  To discard a change, restore the committed file:\n    \
             git --git-dir '{}' --work-tree '{}' restore --source=HEAD -- '<path>'\n  \
             and move a file that was never committed out of the vault. \
             To keep it, copy the file aside, restore it, then send the content with update_project.",
            paths.git_dir().display(),
            paths.home.display()
        )?;
    }
    report_key_checks(report, paths, out)?;
    if !report.writable_by_others.is_empty() {
        let count = report.writable_by_others.len();
        let noun = if count == 1 { "path" } else { "paths" };
        writeln!(
            out,
            "Vault {noun} the group or other users may write ({count}): JoeDocs refuses to write over a change made by hand, so only the server's own account should write the vault (see Keeping the vault to JoeDocs in docs/deployment.md):"
        )?;
        for path in report.writable_by_others.iter().take(10) {
            writeln!(out, "  {path}")?;
        }
        if count > 10 {
            writeln!(out, "  and {} more", count - 10)?;
        }
        writeln!(
            out,
            "  To fix them, as the server's account: chmod -R go-w '{}'",
            paths.home.display()
        )?;
    }
    if !report.unknown_history.is_empty() {
        writeln!(
            out,
            "History commits written by a newer JoeDocs (`reindex` refuses them: use a newer JoeDocs, or restore a backup):"
        )?;
        for commit in &report.unknown_history {
            writeln!(out, "  {commit}")?;
        }
    }
    report_notes(report, out)?;
    if report.problems() == 0 {
        writeln!(out, "No problems found.")?;
    }
    Ok(())
}

/// The notes of [`report_check`], which are not problems: the files whose
/// `created_by_key` the server did not record (JD-153 AMD01-D-04).
fn report_notes(report: &CheckReport, out: &mut dyn Write) -> Result<(), Error> {
    if !report.unrecorded_key_ids.is_empty() {
        writeln!(
            out,
            "Note: files whose `created_by_key` the server did not record (a client could write one before 0.7.4; JoeDocs removes it at the file's next change):"
        )?;
        for file in &report.unrecorded_key_ids {
            writeln!(out, "  {file}")?;
        }
    }
    Ok(())
}

/// The key list part of [`report_check`] (JD-124 REQ-07).
fn report_key_checks(
    report: &CheckReport,
    paths: &Paths,
    out: &mut dyn Write,
) -> Result<(), Error> {
    if !report.key_problems.is_empty() {
        writeln!(
            out,
            "Front matter that breaks the key list (rename a key with `joedocs front-matter rename`, or add it to a key file):"
        )?;
        for problem in &report.key_problems {
            writeln!(out, "  {problem}")?;
        }
    }
    if !report.key_files.is_empty() {
        writeln!(
            out,
            "Key files that are missing, differ from the history, were not written through JoeDocs or are left out of the key list:"
        )?;
        for problem in &report.key_files {
            writeln!(out, "  {problem}")?;
        }
        writeln!(
            out,
            "  To discard a change, restore the committed file:\n    \
             git --git-dir '{}' --work-tree '{}' restore --source=HEAD -- '<path>'\n  \
             and move a file that was never committed out of the vault. \
             To keep it, or to fix a file left out, write it with `joedocs front-matter put`. \
             To remove a file pattern with a part starting with `~`, write its key file again without it: \
             `joedocs front-matter put`, or Edit front matter keys on the project's page (the Front matter keys page for the server's).",
            paths.git_dir().display(),
            paths.home.display()
        )?;
    }
    if !report.single_file.is_empty() {
        writeln!(
            out,
            "Single-file documents (every document is multi-file since 0.7.0; run `joedocs document convert --all`, after renaming any whose folder name is taken):"
        )?;
        for document in &report.single_file {
            writeln!(out, "  {document}")?;
        }
    }
    if !report.reserved_names.is_empty() {
        writeln!(
            out,
            "Names starting with `~`, which JoeDocs keeps for itself since 0.7.2 (rename the document, or the file with `joedocs document move-file`):"
        )?;
        for name in &report.reserved_names {
            writeln!(out, "  {name}")?;
        }
    }
    Ok(())
}

/// Runs a `front-matter` subcommand on this machine's store (JD-124),
/// writing as the administrator. `put` reads its file here.
///
/// # Errors
///
/// Returns store errors, [`Error::Read`] when `put`'s file cannot be read,
/// and [`Error::Output`].
pub fn front_matter(
    store: &mut Store,
    command: &FrontMatterCommand,
    out: &mut dyn Write,
) -> Result<(), Error> {
    match command {
        FrontMatterCommand::Show {
            doc_type,
            project,
            file,
        } => front_matter_show(store, project.as_deref(), doc_type, file.as_deref(), out),
        FrontMatterCommand::Get { project } => front_matter_get(store, project.as_deref(), out),
        FrontMatterCommand::Put {
            file,
            project,
            expected_revision,
            summary,
        } => {
            let content = read_input(file)?;
            let actor = Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT);
            let write = KeyFilePut {
                project: project.as_deref(),
                content: &content,
                expected_revision: *expected_revision,
                summary: summary.as_deref(),
            };
            front_matter_put(store, &actor, &write, out)
        }
        FrontMatterCommand::Rename { old, new, project } => {
            let actor = Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT);
            front_matter_rename(store, &actor, (project, old, new), out)
        }
        FrontMatterCommand::Check { project, fix } => {
            let actor = Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT);
            front_matter_check(store, &actor, (project.as_deref(), *fix), out)
        }
        FrontMatterCommand::Default => front_matter_default(out),
    }
}

/// The text of the file the user named.
///
/// # Errors
///
/// Returns [`Error::Read`].
pub fn read_input(path: &Path) -> Result<String, Error> {
    std::fs::read_to_string(path).map_err(|source| Error::Read {
        path: path.to_owned(),
        source,
    })
}

/// `joedocs front-matter default`: the built-in key list.
///
/// # Errors
///
/// Returns [`Error::Output`].
pub fn front_matter_default(out: &mut dyn Write) -> Result<(), Error> {
    out.write_all(crate::document::keys::BUILT_IN.as_bytes())?;
    Ok(())
}

/// `joedocs front-matter show`: the keys allowed on a type, or one of its
/// files, with each key's layer.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn front_matter_show(
    store: &Store,
    project: Option<&str>,
    doc_type: &str,
    file: Option<&str>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let view = store.key_list_view(project, doc_type, file)?;
    let mut place = format!("{} documents", view.doc_type);
    if let Some(file) = &view.file {
        place = format!("file {file} of {place}");
    }
    match &view.project {
        Some(name) => writeln!(out, "Keys for {place} in project {name}")?,
        None => writeln!(out, "Keys for {place} (built-in and server lists)")?,
    }
    match &view.pattern {
        Some(pattern) => writeln!(out, "File pattern: {pattern}")?,
        None if view.file.is_some() => writeln!(
            out,
            "File pattern: none matches; the keys for every file apply"
        )?,
        None => {}
    }
    writeln!(out, "Mode: {}", view.mode.name())?;
    writeln!(out, "Server key file: revision {}", view.server_revision)?;
    if let Some((revision, exists)) = view.project_file {
        let state = if exists { "" } else { ", no key file" };
        writeln!(out, "Project key file: project revision {revision}{state}")?;
    }
    writeln!(out)?;
    let rows: Vec<Vec<String>> = view
        .rules
        .keys
        .into_iter()
        .map(|(name, rule)| {
            vec![
                name,
                rule.layer.name().to_owned(),
                rule.value.map_or("-", |v| v.name()).to_owned(),
                match (rule.required, rule.required_from_agents) {
                    (true, _) => "yes",
                    (false, true) => "agents",
                    (false, false) => "no",
                }
                .to_owned(),
                if rule.aliases.is_empty() {
                    "-".to_owned()
                } else {
                    rule.aliases.join(", ")
                },
                rule.description,
            ]
        })
        .collect();
    write_table(
        out,
        &[
            "KEY",
            "LAYER",
            "VALUE",
            "REQUIRED",
            "OLD NAMES",
            "DESCRIPTION",
        ],
        &rows,
    )?;
    writeln!(out)?;
    writeln!(out, "Set by the server: {}", view.reserved.join(", "))?;
    writeln!(out, "Checked by the server: {}", view.validated.join(", "))?;
    writeln!(
        out,
        "Your own keys start with \"{}\"; any other key is refused.",
        crate::document::keys::CUSTOM_PREFIX
    )?;
    if !view.short_forms.is_empty() {
        writeln!(out)?;
        writeln!(out, "Short forms for quick links, such as ((ID/AMD01)):")?;
        let rows: Vec<Vec<String>> = view
            .short_forms
            .into_iter()
            .map(|(pattern, form)| vec![pattern, form.form, form.file])
            .collect();
        write_table(out, &["FILE PATTERN", "SHORT FORM", "FILE NAME"], &rows)?;
    }
    Ok(())
}

/// `joedocs front-matter get`: a key file exactly as stored.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn front_matter_get(
    store: &Store,
    project: Option<&str>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let scope = project.map_or(store::KeyScope::Server, store::KeyScope::Project);
    if let (_, Some(text)) = store.key_file(scope)? {
        out.write_all(text.as_bytes())?;
    }
    Ok(())
}

/// A key file to write: [`front_matter_put`]'s arguments.
#[derive(Debug, Clone, Copy)]
pub struct KeyFilePut<'a> {
    /// The project, or `None` for the server's file.
    pub project: Option<&'a str>,
    /// The new file.
    pub content: &'a str,
    /// The revision last read.
    pub expected_revision: u64,
    /// One line for the history.
    pub summary: Option<&'a str>,
}

/// `joedocs front-matter put`: writes a key file as `actor`.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn front_matter_put(
    store: &mut Store,
    actor: &Actor,
    write: &KeyFilePut<'_>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let scope = write
        .project
        .map_or(store::KeyScope::Server, store::KeyScope::Project);
    let written = store.write_key_file(
        actor,
        scope,
        write.content,
        write.expected_revision,
        write.summary,
    )?;
    match write.project {
        Some(name) => writeln!(
            out,
            "Wrote the key file of project {name}: project revision {}",
            written.revision
        )?,
        None => writeln!(
            out,
            "Wrote the server key file: revision {}",
            written.revision
        )?,
    }
    Ok(())
}

/// `front-matter rename`: renames the key `old` to `new` in every live
/// document and file of `project` that has it, as `actor`, and prints the
/// documents changed with their new revisions.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn front_matter_rename(
    store: &mut Store,
    actor: &Actor,
    (project, old, new): (&str, &str, &str),
    out: &mut dyn Write,
) -> Result<(), Error> {
    let renamed = store.rename_front_matter_key(actor, project, old, new)?;
    let count = renamed.documents.len();
    let noun = if count == 1 { "document" } else { "documents" };
    writeln!(
        out,
        "Renamed {old} to {new} in {count} {noun} of project {project}:"
    )?;
    for document in &renamed.documents {
        writeln!(
            out,
            "  {} revision {}",
            document.document_id, document.revision
        )?;
    }
    Ok(())
}

/// What `--fix` does about one key problem, as `check` prints it.
fn planned_change(fix: &KeyFix) -> String {
    match &fix.change {
        KeyChange::Rename(to) => format!("--fix renames {} to {to}", fix.key),
        KeyChange::Skip(_) if fix.unusable.is_some() => {
            format!(
                "--fix skips it: {}",
                fix.unusable.as_deref().unwrap_or_default()
            )
        }
        KeyChange::Skip(taken) => {
            format!("--fix skips it: {taken} is already set; rename or remove one by hand")
        }
        KeyChange::Missing => "--fix leaves it: add the key by hand".to_owned(),
    }
}

/// Why `--fix` left one key problem, or `None` when it fixed it.
fn left_reason(fix: &KeyFix) -> Option<String> {
    match &fix.change {
        KeyChange::Rename(_) => None,
        KeyChange::Skip(_) if fix.unusable.is_some() => fix.unusable.clone(),
        KeyChange::Skip(taken) => Some(format!(
            "{taken} is already set; rename or remove one by hand"
        )),
        KeyChange::Missing => Some("add the key by hand".to_owned()),
    }
}

/// Where a key problem is: `JD-1` or `JD-1 file notes/a`.
fn fix_place(fix: &KeyFix) -> String {
    match &fix.file {
        Some(file) => format!("{} file {file}", fix.document_id),
        None => fix.document_id.clone(),
    }
}

/// `front-matter check [--fix]` (JD-128 REQ-08): without `fix`, prints
/// each key problem of `project` (or every project) and the change
/// `--fix` would make; with `fix`, makes those changes as `actor` and
/// prints each document's new revision, then what it left.
///
/// # Errors
///
/// Returns [`Error::Problems`] with the problems found (or left after a
/// fix), store errors and [`Error::Output`].
pub fn front_matter_check(
    store: &mut Store,
    actor: &Actor,
    (project, fix): (Option<&str>, bool),
    out: &mut dyn Write,
) -> Result<(), Error> {
    if fix {
        return front_matter_fix(store, actor, project, out);
    }
    let found = store.check_front_matter_keys(project)?;
    let (mut total, mut renames, mut skips, mut missing, mut files) = (0, 0, 0, 0, 0);
    let mut patterns = 0;
    for project in &found {
        writeln!(out, "Project {}:", project.project)?;
        for why in &project.left_out {
            writeln!(out, "  {why}")?;
            writeln!(out, "    {LEFT_OUT_FIX}")?;
            total += 1;
            files += 1;
        }
        for why in &project.reserved_patterns {
            writeln!(out, "  {why}")?;
            writeln!(out, "    {RESERVED_FIX}")?;
            total += 1;
            patterns += 1;
        }
        for fix in &project.fixes {
            writeln!(out, "  {}: {}", fix_place(fix), fix.problem)?;
            writeln!(out, "    {}", planned_change(fix))?;
            total += 1;
            match fix.change {
                KeyChange::Rename(_) => renames += 1,
                KeyChange::Skip(_) => skips += 1,
                KeyChange::Missing => missing += 1,
            }
        }
    }
    if total == 0 {
        writeln!(out, "No front matter key problems.")?;
        return Ok(());
    }
    let noun = if total == 1 { "problem" } else { "problems" };
    let files = match files {
        0 => String::new(),
        1 => ", 1 key file left out".to_owned(),
        n => format!(", {n} key files left out"),
    };
    let patterns = match patterns {
        0 => String::new(),
        1 => ", 1 reserved file pattern to remove by hand".to_owned(),
        n => format!(", {n} reserved file patterns to remove by hand"),
    };
    // The same command with `--fix`, so the hint keeps the run's scope
    // (JD-128 AMD01-REQ-06), whether it ran here, with `--server` or
    // through the admin API.
    writeln!(
        out,
        "{total} {noun}: {renames} to fix, {skips} skipped, {missing} to add by hand{files}{patterns}. \
         Run the same command again with `--fix` to fix them."
    )?;
    Err(Error::Problems(total))
}

/// What `--fix` does about a file pattern starting with `~` left out of a
/// key file (JD-137 AMD01-REQ-06).
const RESERVED_FIX: &str =
    "--fix does not change key files; remove the pattern from the key file (front-matter put)";

/// What `--fix` does about a project whose key list leaves out a key file.
const LEFT_OUT_FIX: &str =
    "--fix leaves this project unchanged until the key file merges again; fix or rewrite it first";

/// `front-matter check --fix`: makes the changes as `actor`, prints each
/// document's new revision, then what it left.
fn front_matter_fix(
    store: &mut Store,
    actor: &Actor,
    project: Option<&str>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let fixed = store.fix_front_matter_keys(actor, project)?;
    let mut left = Vec::new();
    for project in &fixed {
        if !project.documents.is_empty() {
            writeln!(
                out,
                "Fixed front matter keys in project {}:",
                project.project
            )?;
            for document in &project.documents {
                writeln!(
                    out,
                    "  {} revision {}",
                    document.document_id, document.revision
                )?;
            }
        }
        left.extend(project.left_out.iter().map(|why| {
            format!(
                "  project {}: {why} (nothing in the project was changed; fix the key file first)",
                project.project
            )
        }));
        left.extend(
            project
                .reserved_patterns
                .iter()
                .map(|why| format!("  project {}: {why} (remove it by hand)", project.project)),
        );
        left.extend(project.fixes.iter().filter_map(|fix| {
            left_reason(fix).map(|why| format!("  {}: {} ({why})", fix_place(fix), fix.problem))
        }));
    }
    if fixed.is_empty() {
        writeln!(out, "No front matter key problems.")?;
    }
    if !left.is_empty() {
        writeln!(out, "Not fixed:")?;
        for line in &left {
            writeln!(out, "{line}")?;
        }
        return Err(Error::Problems(left.len()));
    }
    Ok(())
}

/// Runs a `project` subcommand.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn project(
    store: &mut Store,
    command: &ProjectCommand,
    out: &mut dyn Write,
) -> Result<(), Error> {
    match command {
        ProjectCommand::Add { name, key, title } => {
            let project = store.add_project(name, key, title.as_deref())?;
            writeln!(
                out,
                "Added project {} (key {}): {}",
                project.name, project.key, project.title
            )?;
        }
        ProjectCommand::List => project_list(store, None, out)?,
        ProjectCommand::Roles { name } => project_roles(store, name, out)?,
        ProjectCommand::Role {
            name,
            user_name,
            role,
            ..
        } => project_role(store, ADMIN_AUTHOR, (name, user_name, *role), out)?,
        ProjectCommand::Keys { name, available } => project_keys(store, name, *available, out)?,
        ProjectCommand::Title { name, title } => {
            let project = store.set_project_title(name, title)?;
            writeln!(
                out,
                "Changed the title of project {} to: {}",
                project.name, project.title
            )?;
        }
        ProjectCommand::Set { name, .. } => {
            let actor = Actor::new(ADMIN_AUTHOR, ADMIN_CLIENT);
            project_set(store, &actor, name, &command.fields_change(), out)?;
        }
    }
    Ok(())
}

/// Lists the projects, or those of `visible` only (the projects a user
/// who sees some of them sees; JD-148 REQ-03).
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn project_list(
    store: &Store,
    visible: Option<&std::collections::BTreeSet<String>>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let projects: Vec<_> = store
        .projects()?
        .into_iter()
        .filter(|p| visible.is_none_or(|v| v.contains(&p.name)))
        .collect();
    if projects.is_empty() && visible.is_some() {
        // Someone who may not add one is not told how.
        writeln!(out, "No projects.")?;
        return Ok(());
    }
    if projects.is_empty() {
        writeln!(
            out,
            "No projects. Add one with: joedocs project add <name> --key <KEY>"
        )?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = projects
        .into_iter()
        .map(|p| vec![p.name, p.key, p.documents.to_string(), p.title])
        .collect();
    write_table(out, &["NAME", "KEY", "DOCUMENTS", "TITLE"], &rows)
}

/// `project roles NAME`: each user's role on the project, but the global
/// admins' (JD-148 REQ-05).
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn project_roles(store: &Store, name: &str, out: &mut dyn Write) -> Result<(), Error> {
    let listed = store.project_roles(name)?;
    if listed.is_empty() {
        writeln!(
            out,
            "No users but global admins, who are admins of every project."
        )?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = listed
        .into_iter()
        .map(|l| {
            vec![
                l.user,
                l.role.to_string(),
                l.global.to_string(),
                l.project_role
                    .map_or_else(|| "-".to_owned(), |r| r.to_string()),
            ]
        })
        .collect();
    write_table(out, &["USER", "ROLE", "GLOBAL", "PROJECT ROLE"], &rows)
}

/// `project role NAME USER ROLE` (or `--clear`, `role` `None`), as `by`.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn project_role(
    store: &mut Store,
    by: &str,
    (name, user, role): (&str, &str, Option<store::Role>),
    out: &mut dyn Write,
) -> Result<(), Error> {
    let set = store.set_project_role(by, name, user, role)?;
    match role {
        Some(role) => writeln!(out, "Set the role of {user} on {name} to {role}.")?,
        None => writeln!(
            out,
            "Cleared the role of {user} on {name}; their global role ({}) applies.",
            set.global
        )?,
    }
    Ok(())
}

/// `project keys NAME`: the live API keys with a grant on the project and
/// their permission; with `available`, the names of the live keys with
/// none there (JD-148 D-03).
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn project_keys(
    store: &Store,
    name: &str,
    available: bool,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let project = store
        .project_name(name)?
        .ok_or_else(|| store::Error::ProjectNotFound(name.to_owned()))?;
    let live: Vec<KeyRow> = store
        .keys()?
        .into_iter()
        .filter(|k| k.revoked_at.is_none())
        .collect();
    let grant = |key: &KeyRow| {
        key.grants
            .iter()
            .find(|g| g.project == project)
            .map(|g| g.permission.to_string())
    };
    if available {
        let names: Vec<&str> = live
            .iter()
            .filter(|k| grant(k).is_none())
            .map(|k| k.name.as_str())
            .collect();
        if names.is_empty() {
            writeln!(out, "Every live API key has a grant on {project}.")?;
        }
        for name in names {
            writeln!(out, "{name}")?;
        }
        return Ok(());
    }
    let rows: Vec<Vec<String>> = live
        .iter()
        .filter_map(|k| grant(k).map(|p| vec![k.name.clone(), p]))
        .collect();
    if rows.is_empty() {
        writeln!(out, "No API key is granted {project}.")?;
        return Ok(());
    }
    write_table(out, &["KEY", "PERMISSION"], &rows)
}

/// Sets and clears `name`'s fields (JD-124 REQ-10), as `project set`, and
/// prints what changed and the fields now.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn project_set(
    store: &mut Store,
    actor: &Actor,
    name: &str,
    change: &store::ProjectFieldsChange<'_>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let set = store.set_project_fields(actor, name, change)?;
    let revision = set
        .revision
        .map(|r| format!(" (project revision {r})"))
        .unwrap_or_default();
    writeln!(
        out,
        "Changed {} of project {name}{revision}:",
        set.changed.join(", ")
    )?;
    let unset = || "(unset)".to_owned();
    let rows = [
        ("git_origin", set.fields.git_origin),
        ("agent_profile", set.fields.agent_profile),
        ("owner", set.fields.owner),
    ];
    for (field, value) in rows {
        writeln!(out, "  {field:<14} {}", value.unwrap_or_else(unset))?;
    }
    Ok(())
}

/// Runs a `key` subcommand. `key create` prints the token alone on the last
/// line, so scripts can capture it with `tail -n 1`.
///
/// # Errors
///
/// Returns store errors and [`Error::Output`].
pub fn key(
    store: &mut Store,
    command: &KeyCommand,
    random: &dyn RandomSource,
    out: &mut dyn Write,
) -> Result<(), Error> {
    match command {
        KeyCommand::Create { name, grants } => {
            let created = store.create_key(name, grants, random)?;
            writeln!(
                out,
                "Created API key {} (id {}) with grants: {}",
                created.key.name,
                created.key.id,
                grant_list(&created.key.grants)
            )?;
            writeln!(
                out,
                "The token is shown only now. Give it to the MCP client as:"
            )?;
            writeln!(out, "  Authorization: Bearer <token>")?;
            writeln!(out, "{}", created.token.expose_secret())?;
        }
        KeyCommand::List => {
            let keys = store.keys()?;
            if keys.is_empty() {
                writeln!(
                    out,
                    "No API keys. Create one with: joedocs key create <name> --grant <project>:write"
                )?;
                return Ok(());
            }
            let rows: Vec<Vec<String>> = keys.iter().map(key_row).collect();
            write_table(
                out,
                &["NAME", "ID", "CREATED", "LAST USED", "STATUS", "GRANTS"],
                &rows,
            )?;
        }
        KeyCommand::Grant { name, grants } => {
            let key = store.grant(name, grants)?;
            writeln!(
                out,
                "API key {} grants: {}",
                key.name,
                grant_list(&key.grants)
            )?;
        }
        KeyCommand::Ungrant { name, projects } => {
            let key = store.ungrant(name, projects)?;
            writeln!(
                out,
                "API key {} grants: {}",
                key.name,
                grant_list(&key.grants)
            )?;
        }
        KeyCommand::Rotate { name } => {
            let rotated = store.rotate_key(name, random)?;
            writeln!(
                out,
                "Rotated API key {} (id {}); the old token no longer works.",
                rotated.key.name, rotated.key.id
            )?;
            writeln!(
                out,
                "The new token is shown only now. Give it to the MCP client as:"
            )?;
            writeln!(out, "  Authorization: Bearer <token>")?;
            writeln!(out, "{}", rotated.token.expose_secret())?;
        }
        KeyCommand::Reactivate { name } => {
            let back = store.reactivate_key(name, random)?;
            writeln!(
                out,
                "Reactivated API key {} (id {}); its grants are back: {}. The revoked token never works again.",
                back.key.name,
                back.key.id,
                grant_list(&back.key.grants)
            )?;
            writeln!(
                out,
                "The new token is shown only now. Give it to the MCP client as:"
            )?;
            writeln!(out, "  Authorization: Bearer <token>")?;
            writeln!(out, "{}", back.token.expose_secret())?;
        }
        KeyCommand::Rename { name, new_name } => {
            let key = store.rename_key(name, new_name)?;
            writeln!(
                out,
                "Renamed API key {name} to {} (id {}).",
                key.name, key.id
            )?;
        }
        KeyCommand::Revoke { name } => {
            let key = store.revoke(name)?;
            writeln!(
                out,
                "API key {} is revoked (since {}).",
                key.name,
                key.revoked_at.as_deref().unwrap_or("now")
            )?;
        }
    }
    Ok(())
}

fn key_row(key: &KeyRow) -> Vec<String> {
    vec![
        key.name.clone(),
        key.id.clone(),
        key.created_at.clone(),
        key.last_used_at
            .clone()
            .unwrap_or_else(|| "never".to_owned()),
        if key.revoked_at.is_some() {
            "revoked".to_owned()
        } else {
            "active".to_owned()
        },
        grant_list(&key.grants),
    ]
}

/// What setting a global role did, for the command line, the admin API and
/// the web interface alike: the new role, and the project roles that
/// making the user a global admin cleared, when there were any (JD-148
/// AMD01-REQ-06).
pub(crate) fn role_set_message(name: &str, set: &crate::store::GlobalRoleSet) -> String {
    let set_to = format!("Set the global role of {name} to {}.", set.user.role);
    match set.cleared {
        0 => set_to,
        1 => format!(
            "{set_to} Cleared their 1 project role: a global admin is an admin of every project."
        ),
        n => format!(
            "{set_to} Cleared their {n} project roles: a global admin is an admin of every project."
        ),
    }
}

pub(crate) fn grant_list(grants: &[Grant]) -> String {
    if grants.is_empty() {
        "none".to_owned()
    } else {
        grants
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Writes left-aligned columns separated by two spaces.
pub(crate) fn write_table(
    out: &mut dyn Write,
    header: &[&str],
    rows: &[Vec<String>],
) -> Result<(), Error> {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let last = cells.len().saturating_sub(1);
        let mut text = String::new();
        for (i, (cell, width)) in cells.iter().zip(&widths).enumerate() {
            text.push_str(cell);
            if i < last {
                let pad = width - cell.chars().count() + 2;
                text.push_str(&" ".repeat(pad));
            }
        }
        text
    };
    writeln!(out, "{}", line(header.to_vec()))?;
    for row in rows {
        writeln!(out, "{}", line(row.iter().map(String::as_str).collect()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn check_notes_files_with_an_unrecorded_creating_key_id_as_no_problem() {
        // JD-153 AMD01-D-04.
        let report = crate::store::CheckReport {
            unrecorded_key_ids: vec!["JD-1 file notes".into()],
            ..crate::store::CheckReport::default()
        };
        let paths = crate::store::Paths {
            home: "/vault".into(),
            state_dir: "/state".into(),
        };
        let mut out = Vec::new();
        super::report_check(&report, &paths, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Note: files whose `created_by_key` the server did not record (a client could write one before 0.7.4; JoeDocs removes it at the file's next change):\n  JD-1 file notes\nNo problems found.\n"
        );
        assert_eq!(report.problems(), 0);
    }

    #[test]
    fn check_notes_an_unrecorded_creating_key_id_beside_a_configuration_warning() {
        // JD-154 R2-LOW-02, JD-153 AMD03-REQ-02: a clean store's notes
        // are printed when the run has warnings too.
        let report = crate::store::CheckReport {
            unrecorded_key_ids: vec!["JD-1 file notes".into()],
            ..crate::store::CheckReport::default()
        };
        let paths = crate::store::Paths {
            home: "/vault".into(),
            state_dir: "/state".into(),
        };
        let mut out = Vec::new();
        let result = super::check_report(
            &paths,
            &report,
            &["documents.index_file: is no longer used and is ignored".into()],
            &super::StartProblems::default(),
            &mut out,
        );
        assert!(
            matches!(result, Err(super::Error::Problems(1))),
            "{result:?}"
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Configuration warnings (the server still starts):\n  documents.index_file: is no longer used and is ignored\nNote: files whose `created_by_key` the server did not record (a client could write one before 0.7.4; JoeDocs removes it at the file's next change):\n  JD-1 file notes\n"
        );
    }

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).map_or(0, |m| m.permissions().mode() & 0o777)
    }

    #[test]
    fn exports_never_follow_or_truncate_a_planted_temporary_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let dest = dir.path().join("doc.md");
        let temp = dir.path().join(".doc.md.planted.tmp");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "precious").unwrap();
        std::os::unix::fs::symlink(&victim, &temp).unwrap();
        assert!(write_via(&dest, b"new", &temp).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
        assert!(
            std::fs::symlink_metadata(&temp)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        std::fs::remove_file(&temp).unwrap();
        std::fs::write(&temp, "someone else's").unwrap();
        assert!(write_via(&dest, b"new", &temp).is_err());
        assert_eq!(std::fs::read_to_string(&temp).unwrap(), "someone else's");
        assert!(!dest.exists());
    }

    #[test]
    fn exports_keep_an_existing_mode_and_create_private_files() {
        let dir = tempfile::TempDir::new().unwrap();
        let fresh = dir.path().join("fresh.md");
        write_atomically(&fresh, b"one").unwrap();
        assert_eq!(mode(&fresh), 0o600);
        let shared = dir.path().join("shared.md");
        std::fs::write(&shared, "old").unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomically(&shared, b"two").unwrap();
        assert_eq!(
            (
                mode(&shared),
                std::fs::read_to_string(&shared).unwrap().as_str()
            ),
            (0o644, "two")
        );
        let private = dir.path().join("private.md");
        std::fs::write(&private, "old").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_atomically(&private, b"three").unwrap();
        assert_eq!(mode(&private), 0o600);
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn a_failed_export_leaves_no_temporary_file() {
        let dir = tempfile::TempDir::new().unwrap();
        // A non-empty directory cannot be replaced by a file.
        let dest = dir.path().join("taken");
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(dest.join("inside"), "x").unwrap();
        assert!(write_atomically(&dest, b"new").is_err());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["taken"]);
    }

    use super::*;

    #[test]
    fn keys_without_grants_say_none() {
        assert_eq!(grant_list(&[]), "none");
    }

    #[test]
    fn tables_align_columns() {
        let mut out = Vec::new();
        let rows = vec![
            vec!["joedocs".to_owned(), "JD".to_owned(), "é".to_owned()],
            vec!["a".to_owned(), "LONGKEY".to_owned(), "x".to_owned()],
        ];
        write_table(&mut out, &["NAME", "KEY", "T"], &rows).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "NAME     KEY      T\njoedocs  JD       é\na        LONGKEY  x\n"
        );
    }
}
