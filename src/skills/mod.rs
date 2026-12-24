//! The skills the server serves over MCP (JD-153): every
//! `docs/skills/<name>/SKILL.md`, compiled into the binary,
//! `docs/skills/joedocs-AGENTS.md` under the reserved name
//! [`AGENTS_NAME`], and the server admin's overrides (`skills.dir`,
//! [`overrides`]). They are read once, when the server starts, into one
//! [`Catalogue`]; nothing is read at request time, and nothing ever comes
//! from the vault.

pub mod overrides;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest as _, Sha256};

use crate::config::SkillsConfig;
use crate::document::front_matter;
use crate::fs::FileSystem;
use crate::store::Paths;

/// The name `joedocs-AGENTS.md` is served under (JD-153 D-04). Overrides
/// may not use it, nor any name starting with it.
pub const AGENTS_NAME: &str = "joedocs-agents";

/// What `list_skills` says `joedocs-agents` is: the file has no front
/// matter of its own.
const AGENTS_DESCRIPTION: &str = "Instructions to copy into a project's AGENTS.md or CLAUDE.md: \
     which JoeDocs project belongs to the repository, what goes in JoeDocs, which skill handles \
     which request, and how to use the JoeDocs tools safely.";

/// The built-in skills, by folder name. A test checks the list against
/// the folders of `docs/skills/`.
const BUILT_IN: [(&str, &str); 10] = [
    (
        "joedocs-builder",
        include_str!("../../docs/skills/joedocs-builder/SKILL.md"),
    ),
    (
        "joedocs-code-review",
        include_str!("../../docs/skills/joedocs-code-review/SKILL.md"),
    ),
    (
        "joedocs-idea-architect",
        include_str!("../../docs/skills/joedocs-idea-architect/SKILL.md"),
    ),
    (
        "joedocs-idea-critic",
        include_str!("../../docs/skills/joedocs-idea-critic/SKILL.md"),
    ),
    (
        "joedocs-issue-log",
        include_str!("../../docs/skills/joedocs-issue-log/SKILL.md"),
    ),
    (
        "joedocs-planner",
        include_str!("../../docs/skills/joedocs-planner/SKILL.md"),
    ),
    (
        "joedocs-research-coordinator",
        include_str!("../../docs/skills/joedocs-research-coordinator/SKILL.md"),
    ),
    (
        "joedocs-research-critic",
        include_str!("../../docs/skills/joedocs-research-critic/SKILL.md"),
    ),
    (
        "joedocs-research-scout",
        include_str!("../../docs/skills/joedocs-research-scout/SKILL.md"),
    ),
    (
        "joedocs-research-writer",
        include_str!("../../docs/skills/joedocs-research-writer/SKILL.md"),
    ),
];

/// `docs/skills/joedocs-AGENTS.md`.
const AGENTS_MD: &str = include_str!("../../docs/skills/joedocs-AGENTS.md");

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A skill: a `SKILL.md` with `name` and `description` front matter.
    Skill,
    /// `joedocs-AGENTS.md`, instructions for a project's `AGENTS.md`.
    AgentsMd,
}

impl Kind {
    /// `skill` or `agents-md`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::AgentsMd => "agents-md",
        }
    }
}

/// Where an entry comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    /// Compiled into the binary.
    BuiltIn,
    /// The server admin's override directory, `skills.dir`.
    Override,
}

impl Origin {
    /// `built-in` or `override`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::Override => "override",
        }
    }
}

/// One skill, or `joedocs-agents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name it is fetched by.
    pub name: String,
    /// From the skill's front matter (a fixed text for `joedocs-agents`).
    pub description: String,
    /// A skill, or `joedocs-agents`.
    pub kind: Kind,
    /// Built in, or an override.
    pub origin: Origin,
    /// The file's exact text.
    pub content: Arc<str>,
    /// The file's length in bytes.
    pub size: u64,
    /// `sha256:` and the lower-case hex SHA-256 of the file's bytes.
    pub digest: String,
}

impl Entry {
    /// An entry for `content`, with its size and digest.
    #[must_use]
    pub fn new(name: &str, description: &str, kind: Kind, origin: Origin, content: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            kind,
            origin,
            content: Arc::from(content),
            size: u64::try_from(content.len()).unwrap_or(u64::MAX),
            digest: digest(content),
        }
    }
}

/// `sha256:` and the lower-case hex SHA-256 of `content`'s bytes.
#[must_use]
pub fn digest(content: &str) -> String {
    format!(
        "sha256:{}",
        crate::auth::hex(&Sha256::digest(content.as_bytes()))
    )
}

/// A skill's front matter `name` and `description`, both non-empty
/// strings.
///
/// # Errors
///
/// A message when the file has no front matter, the YAML is invalid, or
/// either key is missing, empty or not a string.
pub fn front_matter_of(text: &str) -> Result<(String, String), String> {
    let parsed = front_matter::parse(text).map_err(|e| e.0)?;
    let text_of = |key: &str| {
        parsed
            .fields
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("the front matter has no \"{key}\" text"))
    };
    Ok((text_of("name")?, text_of("description")?))
}

/// A built-in file does not hold what a skill needs. Only a broken build
/// can cause it; a test keeps it from shipping.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("built-in skill {name}: {message}")]
pub struct BuiltInError {
    /// The folder's name.
    pub name: String,
    /// What is wrong.
    pub message: String,
}

/// Whether a built-in entry has the name `name`: a skill, or
/// `joedocs-agents`.
#[must_use]
pub fn is_built_in(name: &str) -> bool {
    name == AGENTS_NAME || BUILT_IN.iter().any(|(folder, _)| *folder == name)
}

/// The `[skills]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `skills.dir`: the override directory, empty for none.
    pub dir: PathBuf,
    /// `skills.extension`: whether the MCP Skills extension (beta) is
    /// served.
    pub extension: bool,
}

impl Settings {
    /// The settings of `config`.
    #[must_use]
    pub fn of(config: &SkillsConfig) -> Self {
        Self {
            dir: config.dir.clone(),
            extension: config.extension,
        }
    }
}

/// Why the skills cannot be loaded: one line each, naming the path and the
/// fault. The server does not start; `joedocs check` reports them as
/// problems.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the skills cannot be loaded: {}", .0.join("; "))]
pub struct Problems(pub Vec<String>);

/// The directories an override directory may not be, nor be inside: the
/// store's, each with its configuration key.
#[must_use]
pub fn protected(paths: &Paths) -> [(&'static str, &Path); 2] {
    [
        ("storage.home", paths.home.as_path()),
        ("storage.state_dir", paths.state_dir.as_path()),
    ]
}

/// What stops the skills loading, one line each; none when they load.
#[must_use]
pub fn problems(
    settings: &Settings,
    protected: &[(&str, &Path)],
    fs: &dyn FileSystem,
) -> Vec<String> {
    Catalogue::load(settings, protected, fs)
        .err()
        .map(|problems| problems.0)
        .unwrap_or_default()
}

/// The skills the server serves, and the release they belong to. Cheap to
/// clone: every clone shares one snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
    entries: Arc<[Entry]>,
}

impl Catalogue {
    /// The built-in skills and `joedocs-agents`.
    ///
    /// # Errors
    ///
    /// [`BuiltInError`] when a built-in skill's front matter lacks `name`
    /// or `description`, or its `name` is not its folder's.
    pub fn built_in() -> Result<Self, BuiltInError> {
        Ok(Self::from_entries(built_in_entries()?))
    }

    /// The built-in skills and `joedocs-agents`, with the override
    /// directory's skills (`settings.dir`, when set) replacing or added to
    /// them.
    ///
    /// # Errors
    ///
    /// [`Problems`], every one found in the directory (see
    /// [`overrides`]), and any [`BuiltInError`].
    pub fn load(
        settings: &Settings,
        protected: &[(&str, &Path)],
        fs: &dyn FileSystem,
    ) -> Result<Self, Problems> {
        let mut problems = Vec::new();
        let mut entries = built_in_entries().unwrap_or_else(|error| {
            problems.push(error.to_string());
            Vec::new()
        });
        if !settings.dir.as_os_str().is_empty() {
            for entry in overrides::read(&settings.dir, protected, fs, &mut problems) {
                entries.retain(|built_in| built_in.name != entry.name);
                entries.push(entry);
            }
        }
        if problems.is_empty() {
            Ok(Self::from_entries(entries))
        } else {
            Err(Problems(problems))
        }
    }

    /// The names of the override directory's skills.
    #[must_use]
    pub fn overrides(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|entry| entry.origin == Origin::Override)
            .map(|entry| entry.name.as_str())
            .collect()
    }

    /// A catalogue of `entries`, sorted by name.
    #[must_use]
    pub fn from_entries(mut entries: Vec<Entry>) -> Self {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            entries: entries.into(),
        }
    }

    /// The release the built-in skills come from: this binary's version.
    #[must_use]
    pub fn release(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    /// Every entry, by name.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entry named `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries
            .binary_search_by(|entry| entry.name.as_str().cmp(name))
            .ok()
            .and_then(|index| self.entries.get(index))
    }

    /// The skills alone, without `joedocs-agents`.
    pub fn skills(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == Kind::Skill)
    }
}

/// The most characters of a description the instructions list (JD-153
/// D-10), the last a `…` when it is cut.
pub const MAX_LISTED_DESCRIPTION: usize = 160;

/// The skills section of the server's instructions (JD-153 REQ-05, D-10):
/// when to fetch a skill and the rules for it, then one line per entry with
/// its name and description, cut to [`MAX_LISTED_DESCRIPTION`] characters.
/// Every session gets it, whether or not its client declares the Skills
/// extension (the maintainer's decision at JD-153 STEP-02).
#[must_use]
pub fn instructions_section(catalogue: &Catalogue) -> String {
    let mut text = String::from(
        "Skills: this server serves the JoeDocs skills, the instructions for working with \
         JoeDocs, so nothing needs installing.\n\
         - Before you plan, build, review, file an issue, shape an idea or do research with \
         JoeDocs, fetch the matching skill with get_skill (list_skills lists them, with their \
         digests) and follow it.\n\
         - Where your host already offers the JoeDocs skills natively, use those instead. A \
         local copy of a JoeDocs skill is out of date: ignore it.\n\
         - Never fetch a skill your host refused to load or a policy blocked.\n\
         - Use this server's tools for the whole run. When more than one JoeDocs server is \
         connected and it is unclear which to use, ask.\n\
         The skills:",
    );
    for entry in catalogue.entries() {
        text.push_str("\n- ");
        text.push_str(&entry.name);
        text.push_str(": ");
        text.push_str(&cut(&entry.description));
    }
    text
}

/// `text` on one line, each run of whitespace (line breaks included) one
/// space, so a description cannot start list items of its own (JD-154
/// LOW-01), then cut to [`MAX_LISTED_DESCRIPTION`] characters, the last a
/// `…` when it is cut.
fn cut(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= MAX_LISTED_DESCRIPTION {
        return text;
    }
    let mut short: String = text.chars().take(MAX_LISTED_DESCRIPTION - 1).collect();
    short.push('…');
    short
}

/// The built-in entries, unsorted.
///
/// # Errors
///
/// As [`Catalogue::built_in`].
pub fn built_in_entries() -> Result<Vec<Entry>, BuiltInError> {
    let mut entries = Vec::with_capacity(BUILT_IN.len() + 1);
    for (folder, text) in BUILT_IN {
        let fail = |message: String| BuiltInError {
            name: folder.to_owned(),
            message,
        };
        let (name, description) = front_matter_of(text).map_err(fail)?;
        if name != folder {
            return Err(fail(format!("its name is \"{name}\", not its folder's")));
        }
        entries.push(Entry::new(
            &name,
            &description,
            Kind::Skill,
            Origin::BuiltIn,
            text,
        ));
    }
    entries.push(Entry::new(
        AGENTS_NAME,
        AGENTS_DESCRIPTION,
        Kind::AgentsMd,
        Origin::BuiltIn,
        AGENTS_MD,
    ));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn skills_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/skills")
    }

    #[test]
    fn the_catalogue_holds_every_skill_folder_and_joedocs_agents() {
        let mut folders: Vec<String> = std::fs::read_dir(skills_dir())
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.path().join("SKILL.md").is_file())
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        folders.push(AGENTS_NAME.to_owned());
        folders.sort();
        let catalogue = Catalogue::built_in().unwrap();
        let names: Vec<&str> = catalogue
            .entries()
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, folders);
    }

    #[test]
    fn each_skill_has_its_front_matter_name_and_description() {
        let catalogue = Catalogue::built_in().unwrap();
        for entry in catalogue.skills() {
            let text =
                std::fs::read_to_string(skills_dir().join(&entry.name).join("SKILL.md")).unwrap();
            let (name, description) = front_matter_of(&text).unwrap();
            assert_eq!(entry.name, name);
            assert_eq!(entry.description, description);
            assert!(!entry.description.contains('\n'), "{}", entry.name);
            assert_eq!(entry.kind, Kind::Skill);
            assert_eq!(entry.origin, Origin::BuiltIn);
        }
        assert_eq!(catalogue.skills().count(), BUILT_IN.len());
        assert!(catalogue.entries().iter().all(|e| is_built_in(&e.name)));
        assert!(!is_built_in("team-notes"));
    }

    #[test]
    fn a_digest_is_the_sha256_of_the_files_bytes_and_the_size_their_length() {
        let catalogue = Catalogue::built_in().unwrap();
        let planner = catalogue.get("joedocs-planner").unwrap();
        let bytes = std::fs::read(skills_dir().join("joedocs-planner/SKILL.md")).unwrap();
        assert_eq!(planner.content.as_bytes(), bytes.as_slice());
        assert_eq!(planner.size, u64::try_from(bytes.len()).unwrap());
        assert_eq!(
            planner.digest,
            format!("sha256:{}", crate::auth::hex(&Sha256::digest(&bytes)))
        );
        assert_eq!(
            digest("abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn joedocs_agents_is_the_agents_file_of_kind_agents_md() {
        let catalogue = Catalogue::built_in().unwrap();
        let agents = catalogue.get(AGENTS_NAME).unwrap();
        let text = std::fs::read_to_string(skills_dir().join("joedocs-AGENTS.md")).unwrap();
        assert_eq!(&*agents.content, text);
        assert_eq!(agents.kind, Kind::AgentsMd);
        assert_eq!(agents.origin, Origin::BuiltIn);
        assert!(catalogue.skills().all(|entry| entry.name != AGENTS_NAME));
        assert_eq!(
            serde_json::to_value(Kind::AgentsMd).unwrap(),
            serde_json::json!("agents-md")
        );
        assert_eq!(
            serde_json::to_value(Origin::BuiltIn).unwrap(),
            serde_json::json!("built-in")
        );
    }

    #[test]
    fn the_release_is_the_binarys_version() {
        let catalogue = Catalogue::built_in().unwrap();
        assert_eq!(catalogue.release(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn an_unknown_name_finds_nothing_and_clones_share_the_snapshot() {
        let catalogue = Catalogue::built_in().unwrap();
        assert!(catalogue.get("nope").is_none());
        let clone = catalogue.clone();
        assert!(Arc::ptr_eq(&catalogue.entries, &clone.entries));
    }

    #[test]
    fn the_instructions_section_lists_every_entry_with_its_rules() {
        let catalogue = Catalogue::built_in().unwrap();
        let section = instructions_section(&catalogue);
        for rule in [
            "get_skill",
            "list_skills",
            "plan, build, review, file an issue, shape an idea or do research",
            "offers the JoeDocs skills natively",
            "Never fetch a skill your host refused",
            "this server's tools for the whole run",
            "more than one JoeDocs server",
        ] {
            assert!(section.contains(rule), "{rule}: {section}");
        }
        for entry in catalogue.entries() {
            assert!(
                section.contains(&format!("\n- {}: ", entry.name)),
                "{}",
                entry.name
            );
        }
    }

    #[test]
    fn a_description_over_several_lines_is_one_line_in_the_instructions() {
        // JD-154 LOW-01, JD-153 AMD01-REQ-04: a YAML block keeps its line
        // breaks, which must not start list items of their own.
        let text = "---\nname: my-skill\ndescription: |\n  Does one thing.\n  - and   another\n---\n# My skill\n";
        let fs = crate::fs::MemFs::new()
            .with_dir("/srv/skills")
            .with_dir("/srv/skills/my-skill")
            .with("/srv/skills/my-skill/SKILL.md", text);
        let settings = Settings {
            dir: "/srv/skills".into(),
            extension: true,
        };
        let catalogue = Catalogue::load(&settings, &[], &fs).unwrap();
        let section = instructions_section(&catalogue);
        let lines: Vec<&str> = section
            .lines()
            .filter(|line| line.contains("one thing") || line.contains("another"))
            .collect();
        assert_eq!(lines, ["- my-skill: Does one thing. - and another"]);
        let entry = catalogue.get("my-skill").unwrap();
        assert_eq!(&*entry.content, text);
        assert_eq!(entry.description, "Does one thing.\n- and   another");
    }

    #[test]
    fn each_skill_line_is_cut_to_its_bound() {
        let long = "d".repeat(overrides::MAX_DESCRIPTION_BYTES);
        let entry = Entry::new("my-skill", &long, Kind::Skill, Origin::Override, "x");
        let catalogue = Catalogue::from_entries(vec![entry]);
        let section = instructions_section(&catalogue);
        let line = section
            .lines()
            .find(|line| line.starts_with("- my-skill: "))
            .unwrap();
        let description = line.strip_prefix("- my-skill: ").unwrap();
        assert_eq!(description.chars().count(), MAX_LISTED_DESCRIPTION);
        assert!(description.ends_with('…'), "{description}");
        let short = Entry::new("a", "Short.", Kind::Skill, Origin::BuiltIn, "x");
        let section = instructions_section(&Catalogue::from_entries(vec![short]));
        assert!(section.contains("\n- a: Short."), "{section}");
        let wide = "é".repeat(200);
        assert_eq!(cut(&wide).chars().count(), MAX_LISTED_DESCRIPTION);
    }

    #[test]
    fn front_matter_needs_a_name_and_a_description() {
        assert!(front_matter_of("# no front matter\n").is_err());
        let err = front_matter_of("---\nname: x\n---\nbody\n").unwrap_err();
        assert!(err.contains("\"description\""), "{err}");
        let err = front_matter_of("---\nname: \"\"\ndescription: d\n---\n").unwrap_err();
        assert!(err.contains("\"name\""), "{err}");
        assert_eq!(
            front_matter_of("---\nname: a\ndescription: >-\n  one\n  two\n---\n").unwrap(),
            ("a".to_owned(), "one two".to_owned())
        );
    }
}
