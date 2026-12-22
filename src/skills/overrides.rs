//! The server admin's override directory, `skills.dir` (JD-153 D-05, D-06,
//! REQ-03). Each `<dir>/<name>/SKILL.md` replaces the built-in skill of
//! that name, or adds a skill. An override reaches every connected agent
//! as instructions, so the directory is checked whole before any of it is
//! served: one problem anywhere refuses the whole set, and the server does
//! not start.

use std::io;
use std::path::{Path, PathBuf};

use super::{AGENTS_NAME, Entry, Kind, Origin, front_matter_of};
use crate::fs::FileSystem;

/// The largest `SKILL.md` an override may be, in bytes.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
/// The longest description an override may have, in bytes.
pub const MAX_DESCRIPTION_BYTES: usize = 1024;
/// The longest skill name, in bytes (SEP-2640).
pub const MAX_NAME_BYTES: usize = 64;
/// How many levels below the directory are checked; an entry deeper than
/// this refuses the set, as one that cannot be checked (JD-154 MED-02).
const MAX_DEPTH: usize = 16;

/// Whether `name` is a skill name: lower-case ASCII letters, digits and
/// single hyphens, not starting or ending with one, at most 64 bytes.
#[must_use]
pub fn is_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

/// Whether `name` is reserved: `joedocs-agents`, or a name starting with it.
#[must_use]
pub fn is_reserved(name: &str) -> bool {
    name.starts_with(AGENTS_NAME)
}

/// Reads the override directory `dir`, adding a line to `problems` for
/// every fault found. `protected` names the directories an override
/// directory may not be, nor be inside, each with its configuration key.
/// Every entry is checked, at every depth, hidden ones included, without
/// following a link (JD-154 MED-02); only folders whose names do not start
/// with `.` are read as skills.
pub(super) fn read(
    dir: &Path,
    protected: &[(&str, &Path)],
    fs: &dyn FileSystem,
    problems: &mut Vec<String>,
) -> Vec<Entry> {
    let mut fault = |path: &Path, message: String| {
        problems.push(format!("skills.dir: \"{}\" {message}", path.display()));
    };
    if fs.is_symlink(dir) {
        fault(dir, "is a symbolic link".to_owned());
        return Vec::new();
    }
    if !fs.is_dir(dir) {
        let what = if fs.is_file(dir) {
            "is not a directory"
        } else {
            "does not exist"
        };
        fault(dir, what.to_owned());
        return Vec::new();
    }
    writable(dir, fs, &mut fault);
    let canonical = fs.canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut in_store = false;
    for (key, path) in protected {
        if path.as_os_str().is_empty() {
            continue;
        }
        let path = fs.canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if canonical == path {
            fault(dir, format!("is {key}"));
            in_store = true;
        } else if canonical.starts_with(&path) {
            fault(dir, format!("is inside {key} (\"{}\")", path.display()));
            in_store = true;
        }
    }
    // Nothing in the store is read as a skill.
    if in_store {
        return Vec::new();
    }
    let listing = match fs.read_dir_no_follow(dir) {
        Ok(listing) => listing,
        Err(error) => {
            fault(dir, format!("cannot be read: {error}"));
            return Vec::new();
        }
    };
    check_below(dir, 1, fs, &mut fault);
    let mut entries = Vec::new();
    for item in listing.iter().filter(|item| !item.name.starts_with('.')) {
        let folder = dir.join(&item.name);
        if item.is_file || fs.is_symlink(&folder) {
            continue;
        }
        if let Some(entry) = skill(&folder, &item.name, fs, &mut fault) {
            entries.push(entry);
        }
    }
    entries
}

/// The override in `folder`, or `None` after reporting why not.
fn skill(
    folder: &Path,
    name: &str,
    fs: &dyn FileSystem,
    fault: &mut impl FnMut(&Path, String),
) -> Option<Entry> {
    if !is_skill_name(name) {
        fault(
            folder,
            format!(
                "is not a skill name: lower-case letters, digits and single hyphens, \
                 at most {MAX_NAME_BYTES} bytes"
            ),
        );
        return None;
    }
    if is_reserved(name) {
        fault(
            folder,
            format!("is a reserved name (names starting \"{AGENTS_NAME}\")"),
        );
        return None;
    }
    let file = folder.join("SKILL.md");
    // A link or a mode others can write is reported by `check_below`.
    if fs.is_symlink(&file) {
        return None;
    }
    if !fs.is_file(&file) {
        fault(folder, "has no SKILL.md".to_owned());
        return None;
    }
    let text = match fs.read_to_string_limited(&file, MAX_FILE_BYTES) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::FileTooLarge => {
            fault(&file, format!("is over {} KiB", MAX_FILE_BYTES / 1024));
            return None;
        }
        Err(error) => {
            fault(&file, format!("cannot be read: {error}"));
            return None;
        }
    };
    let (front_name, description) = match front_matter_of(&text) {
        Ok(fields) => fields,
        Err(message) => {
            fault(&file, message);
            return None;
        }
    };
    if front_name != name {
        fault(
            &file,
            format!("names the skill \"{front_name}\", not its folder's name"),
        );
        return None;
    }
    if description.len() > MAX_DESCRIPTION_BYTES {
        fault(
            &file,
            format!("has a description over {MAX_DESCRIPTION_BYTES} bytes"),
        );
        return None;
    }
    Some(Entry::new(
        name,
        &description,
        Kind::Skill,
        Origin::Override,
        &text,
    ))
}

/// Reports `path` when users other than its owner can write it, or its
/// permissions cannot be read.
fn writable(path: &Path, fs: &dyn FileSystem, fault: &mut impl FnMut(&Path, String)) {
    match fs.mode(path) {
        Ok(mode) if mode & 0o022 != 0 => fault(
            path,
            format!("can be written by users other than its owner (mode {mode:o})"),
        ),
        Ok(_) => {}
        Err(error) => fault(
            path,
            format!("has permissions that cannot be read: {error}"),
        ),
    }
}

/// Checks every entry of `folder`, `depth` levels below the override
/// directory, and below it, hidden ones included, without following a
/// link: a symbolic link, an entry users other than its owner can write, a
/// folder that cannot be read, and a folder with entries deeper than
/// [`MAX_DEPTH`] are reported (JD-154 MED-02).
fn check_below(
    folder: &Path,
    depth: usize,
    fs: &dyn FileSystem,
    fault: &mut impl FnMut(&Path, String),
) {
    let listing = match fs.read_dir_no_follow(folder) {
        Ok(listing) => listing,
        Err(error) => {
            fault(folder, format!("cannot be read: {error}"));
            return;
        }
    };
    if depth > MAX_DEPTH && !listing.is_empty() {
        fault(
            folder,
            format!(
                "is too deep to check: it has entries more than {MAX_DEPTH} levels below skills.dir"
            ),
        );
        return;
    }
    for item in &listing {
        let path: PathBuf = folder.join(&item.name);
        if fs.is_symlink(&path) {
            fault(&path, "is a symbolic link".to_owned());
            continue;
        }
        writable(&path, fs, fault);
        if !item.is_file {
            check_below(&path, depth + 1, fs, fault);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemFs;
    use crate::skills::{Catalogue, Settings};

    const DIR: &str = "/srv/skills";

    fn skill_text(name: &str, description: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n# {name}\n\nDo it.\n")
    }

    /// The override directory with one valid skill, `my-skill`.
    fn base() -> MemFs {
        MemFs::new()
            .with_dir(DIR)
            .with_dir(format!("{DIR}/my-skill"))
            .with(
                format!("{DIR}/my-skill/SKILL.md"),
                skill_text("my-skill", "My own skill."),
            )
    }

    fn protected() -> Vec<(&'static str, &'static Path)> {
        vec![
            ("storage.home", Path::new("/srv/vault")),
            ("storage.state_dir", Path::new("/srv/state")),
        ]
    }

    fn settings(dir: &str) -> Settings {
        Settings {
            dir: PathBuf::from(dir),
            extension: true,
        }
    }

    fn load(fs: &MemFs) -> Result<Catalogue, Vec<String>> {
        Catalogue::load(&settings(DIR), &protected(), fs).map_err(|problems| problems.0)
    }

    fn problems(fs: &MemFs) -> Vec<String> {
        load(fs).unwrap_err()
    }

    fn one_problem(fs: &MemFs, path: &str, message: &str) {
        let problems = problems(fs);
        assert_eq!(
            problems,
            [format!("skills.dir: \"{path}\" {message}")],
            "{problems:?}"
        );
    }

    #[test]
    fn a_valid_override_is_added_and_one_with_a_built_in_name_replaces_it() {
        let fs = base()
            .with_dir(format!("{DIR}/joedocs-planner"))
            .with(
                format!("{DIR}/joedocs-planner/SKILL.md"),
                skill_text("joedocs-planner", "Our planner."),
            )
            .with(format!("{DIR}/README.md"), "notes, ignored")
            .with_dir(format!("{DIR}/.git"));
        let catalogue = load(&fs).unwrap();
        let mine = catalogue.get("my-skill").unwrap();
        assert_eq!(mine.origin, Origin::Override);
        assert_eq!(mine.kind, Kind::Skill);
        assert_eq!(mine.description, "My own skill.");
        assert_eq!(&*mine.content, skill_text("my-skill", "My own skill."));
        let planner = catalogue.get("joedocs-planner").unwrap();
        assert_eq!(planner.origin, Origin::Override);
        assert_eq!(planner.description, "Our planner.");
        let built_in = Catalogue::built_in().unwrap();
        assert_eq!(catalogue.entries().len(), built_in.entries().len() + 1);
        assert_eq!(
            catalogue.get("joedocs-builder"),
            built_in.get("joedocs-builder")
        );
    }

    #[test]
    fn no_directory_serves_the_built_in_skills() {
        let catalogue = Catalogue::load(&settings(""), &protected(), &MemFs::new()).unwrap();
        assert_eq!(catalogue, Catalogue::built_in().unwrap());
    }

    #[test]
    fn a_missing_directory_or_a_file_refuses_the_set() {
        one_problem(&MemFs::new(), DIR, "does not exist");
        one_problem(&MemFs::new().with(DIR, "x"), DIR, "is not a directory");
    }

    #[test]
    fn a_symbolic_link_anywhere_refuses_the_set() {
        one_problem(&base().with_symlink(DIR), DIR, "is a symbolic link");
        let folder = format!("{DIR}/my-skill");
        one_problem(&base().with_symlink(&folder), &folder, "is a symbolic link");
        let file = format!("{DIR}/my-skill/SKILL.md");
        one_problem(&base().with_symlink(&file), &file, "is a symbolic link");
        let deep = format!("{DIR}/my-skill/refs/more/notes.md");
        let fs = base()
            .with_dir(format!("{DIR}/my-skill/refs"))
            .with_dir(format!("{DIR}/my-skill/refs/more"))
            .with(&deep, "x")
            .with_symlink(&deep);
        one_problem(&fs, &deep, "is a symbolic link");
        let top = format!("{DIR}/notes.md");
        one_problem(
            &base().with(&top, "x").with_symlink(&top),
            &top,
            "is a symbolic link",
        );
    }

    #[test]
    fn a_directory_or_file_others_can_write_refuses_the_set() {
        let message =
            |mode: &str| format!("can be written by users other than its owner (mode {mode})");
        one_problem(&base().with_mode(DIR, 0o777), DIR, &message("777"));
        let folder = format!("{DIR}/my-skill");
        one_problem(&base().with_mode(&folder, 0o775), &folder, &message("775"));
        let file = format!("{DIR}/my-skill/SKILL.md");
        one_problem(&base().with_mode(&file, 0o646), &file, &message("646"));
        load(&base().with_mode(DIR, 0o700).with_mode(&file, 0o600)).unwrap();
    }

    #[test]
    fn every_entry_at_every_depth_is_checked_hidden_ones_included() {
        // JD-154 MED-02, JD-153 AMD01-REQ-02.
        let message =
            |mode: &str| format!("can be written by users other than its owner (mode {mode})");
        // Hidden links, at the top and inside a skill.
        let top = format!("{DIR}/.hidden");
        one_problem(
            &base().with(&top, "x").with_symlink(&top),
            &top,
            "is a symbolic link",
        );
        let inner = format!("{DIR}/my-skill/.link");
        one_problem(
            &base().with(&inner, "x").with_symlink(&inner),
            &inner,
            "is a symbolic link",
        );
        // A hidden file others can write.
        let notes = format!("{DIR}/.notes");
        one_problem(
            &base().with(&notes, "x").with_mode(&notes, 0o666),
            &notes,
            &message("666"),
        );
        // A writable file at the top, which is not a skill.
        let readme = format!("{DIR}/README.md");
        one_problem(
            &base().with(&readme, "x").with_mode(&readme, 0o664),
            &readme,
            &message("664"),
        );
        // A writable directory and file inside a skill.
        let refs = format!("{DIR}/my-skill/refs");
        one_problem(
            &base().with_dir(&refs).with_mode(&refs, 0o775),
            &refs,
            &message("775"),
        );
        let note = format!("{refs}/a.md");
        one_problem(
            &base()
                .with_dir(&refs)
                .with(&note, "x")
                .with_mode(&note, 0o664),
            &note,
            &message("664"),
        );
        // Inside a hidden directory too.
        let git = format!("{DIR}/.git/hooks");
        one_problem(
            &base()
                .with_dir(format!("{DIR}/.git"))
                .with_dir(&git)
                .with_mode(&git, 0o777),
            &git,
            &message("777"),
        );
    }

    /// `base()` with `levels` nested folders `d1/d2/...` in `my-skill`, and
    /// the path of the deepest.
    fn nested(levels: usize) -> (MemFs, String) {
        let mut fs = base();
        let mut path = format!("{DIR}/my-skill");
        for level in 1..=levels {
            path = format!("{path}/d{level}");
            fs = fs.with_dir(&path);
        }
        (fs, path)
    }

    #[test]
    fn a_tree_too_deep_to_check_refuses_the_set() {
        // `my-skill` is 1 level below the directory, so `d15` is the 16th
        // and anything in it is too deep.
        let (fs, deepest) = nested(14);
        load(&fs.with(format!("{deepest}/notes.md"), "x")).unwrap();
        load(&nested(15).0).unwrap();
        let (fs, deepest) = nested(16);
        let (_, parent) = nested(15);
        let message = format!(
            "is too deep to check: it has entries more than {MAX_DEPTH} levels below skills.dir"
        );
        one_problem(&fs, &parent, &message);
        // A link down there is refused too, never passed over.
        let link = format!("{deepest}/link");
        one_problem(&fs.with(&link, "x").with_symlink(&link), &parent, &message);
    }

    #[test]
    fn a_directory_inside_or_equal_to_the_store_refuses_the_set() {
        let settings = |dir: &str| settings(dir);
        let fs = MemFs::new()
            .with_dir("/srv/vault")
            .with_dir("/srv/vault/skills")
            .with_dir("/srv/state");
        let problems = |dir: &str| {
            Catalogue::load(&settings(dir), &protected(), &fs)
                .unwrap_err()
                .0
        };
        assert_eq!(
            problems("/srv/vault/skills"),
            ["skills.dir: \"/srv/vault/skills\" is inside storage.home (\"/srv/vault\")"]
        );
        assert_eq!(
            problems("/srv/state"),
            ["skills.dir: \"/srv/state\" is storage.state_dir"]
        );
        assert_eq!(
            problems("/srv/vault"),
            ["skills.dir: \"/srv/vault\" is storage.home"]
        );
        let unset = [("storage.home", Path::new(""))];
        Catalogue::load(&settings("/srv/vault/skills"), &unset, &fs).unwrap();
    }

    #[test]
    fn a_bad_reserved_or_mismatched_name_refuses_the_set() {
        let with_skill = |folder: &str, name: &str| {
            MemFs::new()
                .with_dir(DIR)
                .with_dir(format!("{DIR}/{folder}"))
                .with(format!("{DIR}/{folder}/SKILL.md"), skill_text(name, "D."))
        };
        let bad = "is not a skill name: lower-case letters, digits and single hyphens, \
                   at most 64 bytes";
        for folder in ["My-Skill", "my--skill", "-my", "my-", "my_skill"] {
            one_problem(&with_skill(folder, folder), &format!("{DIR}/{folder}"), bad);
        }
        let long = "a".repeat(65);
        one_problem(&with_skill(&long, &long), &format!("{DIR}/{long}"), bad);
        load(&with_skill(&"a".repeat(64), &"a".repeat(64))).unwrap();
        let reserved = "is a reserved name (names starting \"joedocs-agents\")";
        for folder in ["joedocs-agents", "joedocs-agents-local"] {
            one_problem(
                &with_skill(folder, folder),
                &format!("{DIR}/{folder}"),
                reserved,
            );
        }
        one_problem(
            &with_skill("my-skill", "other-skill"),
            &format!("{DIR}/my-skill/SKILL.md"),
            "names the skill \"other-skill\", not its folder's name",
        );
    }

    #[test]
    fn missing_or_invalid_front_matter_refuses_the_set() {
        let file = format!("{DIR}/my-skill/SKILL.md");
        let with_text = |text: &str| base().with(&file, text);
        one_problem(
            &with_text("# My skill\n"),
            &file,
            "the document does not start with a front matter block",
        );
        one_problem(
            &with_text("---\nname: my-skill\n---\n# My skill\n"),
            &file,
            "the front matter has no \"description\" text",
        );
        let problems = problems(&with_text("---\nname: [my-skill\n---\n"));
        assert!(
            problems[0].starts_with(&format!(
                "skills.dir: \"{file}\" invalid front matter YAML: "
            )),
            "{problems:?}"
        );
        let folder = format!("{DIR}/empty");
        one_problem(&base().with_dir(&folder), &folder, "has no SKILL.md");
    }

    #[test]
    fn a_file_or_description_over_its_bound_refuses_the_set() {
        let file = format!("{DIR}/my-skill/SKILL.md");
        let text = skill_text("my-skill", "D.") + &"x".repeat(MAX_FILE_BYTES);
        one_problem(&base().with(&file, text), &file, "is over 256 KiB");
        let text = skill_text("my-skill", "D.");
        let pad = "x".repeat(MAX_FILE_BYTES - text.len());
        load(&base().with(&file, text + &pad)).unwrap();
        let long = "d".repeat(MAX_DESCRIPTION_BYTES + 1);
        one_problem(
            &base().with(&file, skill_text("my-skill", &long)),
            &file,
            "has a description over 1024 bytes",
        );
        let longest = "d".repeat(MAX_DESCRIPTION_BYTES);
        load(&base().with(&file, skill_text("my-skill", &longest))).unwrap();
    }

    #[test]
    fn every_problem_is_reported_not_just_the_first() {
        let fs = base()
            .with_mode(DIR, 0o777)
            .with_dir(format!("{DIR}/Bad"))
            .with_dir(format!("{DIR}/empty"));
        let problems = problems(&fs);
        assert_eq!(problems.len(), 3, "{problems:?}");
        let error = Catalogue::load(&settings(DIR), &protected(), &fs).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("the skills cannot be loaded: skills.dir: "),
            "{error}"
        );
    }

    #[test]
    fn the_checks_hold_on_the_real_file_system() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("skills");
        let folder = dir.join("my-skill");
        std::fs::create_dir_all(&folder).unwrap();
        for path in [&dir, &folder] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let file = folder.join("SKILL.md");
        std::fs::write(&file, skill_text("my-skill", "Mine.")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let settings = Settings {
            dir: dir.clone(),
            extension: true,
        };
        let fs = crate::fs::RealFs;
        let catalogue = Catalogue::load(&settings, &protected(), &fs).unwrap();
        assert_eq!(catalogue.get("my-skill").unwrap().origin, Origin::Override);

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        let problems = Catalogue::load(&settings, &protected(), &fs).unwrap_err().0;
        assert_eq!(
            problems,
            [format!(
                "skills.dir: \"{}\" can be written by users other than its owner (mode 666)",
                file.display()
            )]
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

        let link = folder.join("refs");
        std::os::unix::fs::symlink("/etc", &link).unwrap();
        let problems = Catalogue::load(&settings, &protected(), &fs).unwrap_err().0;
        assert_eq!(
            problems,
            [format!(
                "skills.dir: \"{}\" is a symbolic link",
                link.display()
            )]
        );
        std::fs::remove_file(&link).unwrap();

        let linked = root.path().join("linked");
        std::os::unix::fs::symlink(&dir, &linked).unwrap();
        let through_link = Settings {
            dir: linked.clone(),
            extension: true,
        };
        let problems = Catalogue::load(&through_link, &protected(), &fs)
            .unwrap_err()
            .0;
        assert_eq!(
            problems,
            [format!(
                "skills.dir: \"{}\" is a symbolic link",
                linked.display()
            )]
        );

        let inside = [("storage.home", root.path())];
        let problems = Catalogue::load(&settings, &inside, &fs).unwrap_err().0;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("is inside storage.home"),
            "{problems:?}"
        );
    }

    #[test]
    fn skill_names_follow_the_sep_2640_rule() {
        assert!(is_skill_name("a"));
        assert!(is_skill_name("my-skill-2"));
        assert!(!is_skill_name(""));
        assert!(!is_skill_name("a b"));
        assert!(is_reserved("joedocs-agents"));
        assert!(is_reserved("joedocs-agents2"));
        assert!(!is_reserved("joedocs-agent"));
    }
}
