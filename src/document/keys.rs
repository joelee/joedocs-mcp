//! The front matter key list (JD-124): which custom keys a document of each
//! type, and each file of a multi-file document, may carry.
//!
//! A key list comes in layers: the built-in list compiled into the binary
//! ([`BUILT_IN`]), then the server's key file (`<home>/.joedocs.toml`), then
//! the project's (`<home>/<project>/.joedocs.toml`). Each layer is a
//! [`KeyFile`]; [`KeyList::merge`] combines them, the nearer layer winning
//! key by key and field by field.
//!
//! Scopes: `[keys.<name>]` applies to every main file and every sub-file;
//! `[types.<type>.keys.<name>]` to the main file of a document of that type;
//! `[types.<type>.files."<pattern>".keys.<name>]` to the sub-files whose
//! path (inside the document's folder, without `.md`) matches the pattern,
//! where `*` matches any characters except `/`. The first matching pattern
//! applies; a sub-file matching none gets only the common keys.
//!
//! Pure code with no I/O.

use std::collections::BTreeMap;

use indexmap::{IndexMap, IndexSet};
use serde::Deserialize;
use serde_json::Value;

use super::front_matter::{
    FILE_SERVER_OWNED, Fields, KEY_IDS, SERVER_OWNED, VALIDATED, is_key_name,
};

/// The key file's name, at the vault root and in each project's folder.
pub const FILE_NAME: &str = ".joedocs.toml";

/// The key file format version this build reads.
pub const VERSION: u32 = 1;

/// The prefix of agents' and users' own keys, which need no listing.
pub const CUSTOM_PREFIX: &str = "x_";

/// The built-in key list, in the key file format.
pub const BUILT_IN: &str = include_str!("keys_default.toml");

/// A key file could not be read, or breaks a rule.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct KeyFileError(pub String);

fn fail<T>(message: impl Into<String>) -> Result<T, KeyFileError> {
    Err(KeyFileError(message.into()))
}

/// The kind of value a key holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueKind {
    /// Text.
    String,
    /// A number.
    Number,
    /// `true` or `false`.
    Boolean,
    /// A list of strings, numbers or booleans.
    List,
    /// One document ID, such as `JD-42`.
    Id,
    /// A list of document IDs.
    Ids,
}

impl ValueKind {
    /// The name used in key files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::List => "list",
            Self::Id => "id",
            Self::Ids => "ids",
        }
    }
}

/// Where a key's settings came from: the nearest layer that set any field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// The list compiled into the binary.
    BuiltIn,
    /// The server's key file, at the vault root.
    Server,
    /// The project's key file.
    Project,
}

impl Layer {
    /// The name shown to clients.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::Server => "server",
            Self::Project => "project",
        }
    }
}

/// One key's settings in one layer; every field may be left out.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    /// What the key means.
    pub description: Option<String>,
    /// Whether a new document (or a new matching sub-file) must have it.
    pub required: Option<bool>,
    /// Whether an agent creating the document (or the matching sub-file)
    /// must give it (JD-156 AMD01-REQ-06).
    pub required_from_agents: Option<bool>,
    /// The kind of value.
    pub value: Option<ValueKind>,
    /// The values allowed, when the key is an enumeration.
    pub values: Option<Vec<Value>>,
    /// Old names, refused with this key's name in the message.
    pub aliases: Option<Vec<String>>,
    /// `false` takes the key away in this scope.
    pub allowed: Option<bool>,
}

impl RuleSpec {
    /// `self` with every field `nearer` sets taking its place.
    fn overlay(&mut self, nearer: &Self) {
        if nearer.description.is_some() {
            self.description.clone_from(&nearer.description);
        }
        if nearer.required.is_some() {
            self.required = nearer.required;
        }
        if nearer.required_from_agents.is_some() {
            self.required_from_agents = nearer.required_from_agents;
        }
        if nearer.value.is_some() {
            self.value = nearer.value;
        }
        if nearer.values.is_some() {
            self.values.clone_from(&nearer.values);
        }
        if nearer.aliases.is_some() {
            self.aliases.clone_from(&nearer.aliases);
        }
        if nearer.allowed.is_some() {
            self.allowed = nearer.allowed;
        }
    }
}

type Specs = BTreeMap<String, RuleSpec>;

/// The keys of the sub-files matching one pattern, and their short form.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSpec {
    /// The keys, by name; `None` when the file gives no `keys` table, so a
    /// pattern with only a short form is told from one with no keys
    /// (JD-138 AMD01-REQ-01).
    #[serde(default)]
    pub keys: Option<Specs>,
    /// The short form quick links may name these files by (JD-138 D-14).
    pub short_form: Option<ShortForm>,
}

/// The longest short form, in characters.
pub const MAX_SHORT_FORM_CHARS: usize = 32;

/// The number in a short form and in its file name.
const NUMBER: &str = "{n}";

/// A short form for the files of one pattern (JD-138 D-14): a quick link
/// `((JD-137/AMD01))` names the file of the pattern whose name (its last
/// part) matches `file` with `{n}` as the digits written, `01-*`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShortForm {
    /// Upper-case ASCII letters, `-` and `_` around one `{n}`, such as
    /// `AMD{n}`.
    pub form: String,
    /// The file name, in the pattern syntax, with one `{n}`, such as
    /// `{n}-*`.
    pub file: String,
}

impl ShortForm {
    /// The digits `name` gives this form, when it fits it, case as
    /// written: `AMD01` gives `01` for `AMD{n}`; `amd01` gives none.
    #[must_use]
    pub fn digits<'n>(&self, name: &'n str) -> Option<&'n str> {
        let (before, after) = self.form.split_once(NUMBER)?;
        let digits = name.strip_prefix(before)?.strip_suffix(after)?;
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
    }

    /// The name a file must have for `digits`: `file` with `{n}` as them.
    #[must_use]
    pub fn file_name(&self, digits: &str) -> String {
        self.file.replace(NUMBER, digits)
    }

    /// Whether the file at `path` is one this form names with `digits`.
    #[must_use]
    pub fn names(&self, digits: &str, path: &str) -> bool {
        let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
        pattern_matches(&self.file_name(digits), name)
    }

    /// Checks the rules of D-14, naming the field at `at`.
    fn check(&self, at: &str) -> Result<(), KeyFileError> {
        let form = &self.form;
        let file = &self.file;
        if form.matches(NUMBER).count() != 1 {
            return fail(format!(
                "{at}: form \"{form}\" must hold exactly one {NUMBER}"
            ));
        }
        if !form
            .replace(NUMBER, "")
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b == b'-' || b == b'_')
        {
            return fail(format!(
                "{at}: form \"{form}\" must be upper-case ASCII letters, \"-\" and \"_\" around one {NUMBER}"
            ));
        }
        if !form.bytes().any(|b| b.is_ascii_uppercase()) {
            return fail(format!("{at}: form \"{form}\" must hold a letter"));
        }
        if form.chars().count() > MAX_SHORT_FORM_CHARS {
            return fail(format!(
                "{at}: form \"{form}\" must be at most {MAX_SHORT_FORM_CHARS} characters"
            ));
        }
        if file.matches(NUMBER).count() != 1 {
            return fail(format!(
                "{at}: file \"{file}\" must hold exactly one {NUMBER}"
            ));
        }
        if file.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '"' | '\\' | '<' | '>' | ':' | '|' | '?' | '#' | '^' | '[' | ']'
                )
        }) {
            return fail(format!(
                "{at}: file \"{file}\" must be a file name, in the pattern syntax (no \"/\")"
            ));
        }
        let (before, after) = file.split_once(NUMBER).unwrap_or_default();
        let touches = |c: Option<char>| c.is_some_and(|c| c == '*' || c.is_ascii_digit());
        if touches(before.chars().last()) || touches(after.chars().next()) {
            return fail(format!(
                "{at}: file \"{file}\": {NUMBER} must not be next to * or a digit"
            ));
        }
        Ok(())
    }
}

/// The keys of one document type.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeSpec {
    /// The main file's keys, by name.
    #[serde(default)]
    pub keys: Specs,
    /// Sub-file keys, by path pattern, in the file's order.
    #[serde(default)]
    pub files: IndexMap<String, FileSpec>,
}

/// One layer of the key list: the built-in list or a `.joedocs.toml`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyFile {
    /// The format version; must be [`VERSION`].
    pub version: u32,
    /// Keys for every file of every type.
    #[serde(default)]
    pub keys: Specs,
    /// Keys by document type.
    #[serde(default)]
    pub types: BTreeMap<String, TypeSpec>,
    /// The project's own fields; only in a project's key file (JD-124
    /// REQ-10).
    #[serde(default)]
    pub project: ProjectSpec,
}

/// The `[project]` table of a project's key file: fields about the project
/// that agents read with `get_project` (JD-124 REQ-10).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSpec {
    /// Where the project's code lives: an `https` or `ssh` URL, or the
    /// `git@host:path` form, with no password or token in it.
    pub git_origin: Option<String>,
    /// One line on the agent to use for the project.
    pub agent_profile: Option<String>,
}

impl ProjectSpec {
    /// Whether it sets nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.git_origin.is_none() && self.agent_profile.is_none()
    }
}

/// The longest `agent_profile`, in characters.
pub const MAX_AGENT_PROFILE_CHARS: usize = 500;

/// Checks a `git_origin`: `https://host/path`, `ssh://[user@]host/path` or
/// `[user@]host:path`, with no password, token or user information an
/// `https` URL could carry a token in, no query or fragment (`?`, `#`),
/// which could carry one too (JD-124 AMD01-REQ-01), and no spaces. The
/// messages never repeat the value.
///
/// # Errors
///
/// Returns what is wrong, in a sentence.
pub fn check_git_origin(url: &str) -> Result<(), String> {
    const FORMS: &str =
        "must use https or ssh (https://host/path, ssh://host/path or git@host:path)";
    if url.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("must not contain a space or control character".to_owned());
    }
    if url.contains(['?', '#']) {
        return Err(
            "must not hold a query or fragment (`?` or `#`), which could carry a token".to_owned(),
        );
    }
    let (authority, path) = if let Some(rest) = url.strip_prefix("https://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.contains('@') {
            return Err(
                "must not hold user information (a name, password or token) in an https URL"
                    .to_owned(),
            );
        }
        (authority, path)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = match authority.rsplit_once('@') {
            Some((user, _)) if user.contains(':') => {
                return Err("must not hold a password".to_owned());
            }
            Some((_, host)) => host,
            None => authority,
        };
        (host, path)
    } else if url.contains("://") || !url.contains(':') || url.starts_with('/') {
        return Err(FORMS.to_owned());
    } else {
        let after_user = match url.split_once('@') {
            Some((user, _)) if user.contains(':') => {
                return Err("must not hold a password".to_owned());
            }
            Some((_, rest)) => rest,
            None => url,
        };
        let (host, path) = after_user.split_once(':').unwrap_or((after_user, ""));
        if host.contains('/') {
            return Err(FORMS.to_owned());
        }
        (host, path)
    };
    let host = authority.split(':').next().unwrap_or_default();
    if host.is_empty() {
        return Err("needs a host".to_owned());
    }
    if path.is_empty() {
        return Err("needs a path to the repository".to_owned());
    }
    Ok(())
}

/// Checks an `agent_profile`: one line, not empty, at most
/// [`MAX_AGENT_PROFILE_CHARS`] characters.
///
/// # Errors
///
/// Returns what is wrong, in a sentence.
pub fn check_agent_profile(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("must not be empty".to_owned());
    }
    if text.chars().any(char::is_control) {
        return Err("must be one line, with no control characters".to_owned());
    }
    if text.chars().count() > MAX_AGENT_PROFILE_CHARS {
        return Err(format!(
            "must be at most {MAX_AGENT_PROFILE_CHARS} characters"
        ));
    }
    Ok(())
}

impl KeyFile {
    /// Parses and checks a key file's text.
    ///
    /// # Errors
    ///
    /// Returns [`KeyFileError`] when the text is not TOML in this format,
    /// has another version, or breaks a naming rule (see [`KeyFile::check`]).
    pub fn parse(text: &str) -> Result<Self, KeyFileError> {
        let file = Self::parse_unchecked(text)?;
        file.check()?;
        Ok(file)
    }

    /// Parses a key file already committed, which an older release could
    /// have written under older rules: as [`KeyFile::parse`], but each file
    /// pattern with a part starting with `~` (reserved from
    /// 0.7.2) is left out rather than refusing the whole file, and named
    /// in the list returned, as `types.<type>.files."<pattern>"` (JD-137
    /// AMD01-REQ-06). Writing a key file still uses [`KeyFile::parse`].
    ///
    /// # Errors
    ///
    /// As [`KeyFile::parse`], for any other broken rule.
    pub fn parse_committed(text: &str) -> Result<(Self, Vec<String>), KeyFileError> {
        let mut file = Self::parse_unchecked(text)?;
        let mut left_out = Vec::new();
        for (doc_type, spec) in &mut file.types {
            spec.files.retain(|pattern, _| {
                let reserved = pattern
                    .split('/')
                    .any(|part| part.starts_with(super::RESERVED_MARK));
                if reserved {
                    left_out.push(format!("types.{doc_type}.files.\"{pattern}\""));
                }
                !reserved
            });
        }
        file.check()?;
        Ok((file, left_out))
    }

    /// The file as written, with its file patterns in their order, not yet
    /// checked against the rules.
    fn parse_unchecked(text: &str) -> Result<Self, KeyFileError> {
        let invalid = |message: String| {
            let first = message.lines().next().unwrap_or_default().to_owned();
            KeyFileError(format!("invalid key file: {first}"))
        };
        let mut file: Self = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
        // `toml` does not keep table order, and the first matching file
        // pattern wins (D-08), so take the patterns' order from `toml_edit`.
        let document: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e: toml_edit::TomlError| invalid(e.to_string()))?;
        for (doc_type, spec) in &mut file.types {
            let order: Vec<String> = document
                .get("types")
                .and_then(|t| t.get(doc_type))
                .and_then(|t| t.get("files"))
                .and_then(toml_edit::Item::as_table_like)
                .map(|files| files.iter().map(|(name, _)| name.to_owned()).collect())
                .unwrap_or_default();
            let mut files = std::mem::take(&mut spec.files);
            for name in order {
                if let Some(entry) = files.shift_remove(&name) {
                    spec.files.insert(name, entry);
                }
            }
            spec.files.extend(files);
        }
        Ok(file)
    }

    /// Checks the rules a single file must keep: its version, key and alias
    /// names, no reserved or validated key, no key starting with `x_`, and
    /// well-formed patterns and values.
    ///
    /// # Errors
    ///
    /// Returns the first broken rule.
    pub fn check(&self) -> Result<(), KeyFileError> {
        if self.version != VERSION {
            return fail(format!(
                "key file version {} is not supported (this build reads version {VERSION})",
                self.version
            ));
        }
        check_specs("keys", &self.keys, Scope::Main)?;
        for (doc_type, spec) in &self.types {
            if !super::is_slug(doc_type) {
                return fail(format!("type \"{doc_type}\" is not a slug"));
            }
            check_specs(&format!("types.{doc_type}.keys"), &spec.keys, Scope::Main)?;
            for (pattern, file) in &spec.files {
                check_pattern(pattern)?;
                if let Some(keys) = &file.keys {
                    check_specs(
                        &format!("types.{doc_type}.files.\"{pattern}\".keys"),
                        keys,
                        Scope::File,
                    )?;
                }
                if let Some(short_form) = &file.short_form {
                    if let Some((other, _)) = spec.files.iter().find(|(p, f)| {
                        *p != pattern
                            && f.short_form
                                .as_ref()
                                .is_some_and(|f| f.form == short_form.form)
                    }) {
                        let (first, second) =
                            if spec.files.get_index_of(other) < spec.files.get_index_of(pattern) {
                                (other, pattern)
                            } else {
                                (pattern, other)
                            };
                        return fail(format!(
                            "type {doc_type}: files \"{first}\" and \"{second}\" both have the short form {}",
                            short_form.form
                        ));
                    }
                    short_form
                        .check(&format!("types.{doc_type}.files.\"{pattern}\".short_form"))?;
                }
            }
        }
        if let Some(url) = &self.project.git_origin {
            check_git_origin(url).map_err(|m| KeyFileError(format!("project.git_origin {m}")))?;
        }
        if let Some(text) = &self.project.agent_profile {
            check_agent_profile(text)
                .map_err(|m| KeyFileError(format!("project.agent_profile {m}")))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// A main file, or the common keys that also reach sub-files.
    Main,
    /// Sub-files only.
    File,
}

fn check_specs(at: &str, specs: &Specs, scope: Scope) -> Result<(), KeyFileError> {
    for (name, spec) in specs {
        check_name(at, name, scope)?;
        for alias in spec.aliases.iter().flatten() {
            if !is_key_name(alias) {
                return fail(format!("{at}.{name}: alias \"{alias}\" is not a key name"));
            }
            if alias == name {
                return fail(format!("{at}.{name}: a key cannot be its own alias"));
            }
            if is_reserved(alias, scope) {
                return fail(format!(
                    "{at}.{name}: alias \"{alias}\" is a key JoeDocs reserves"
                ));
            }
        }
        for value in spec.values.iter().flatten() {
            if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
                return fail(format!(
                    "{at}.{name}: values must be strings, numbers or booleans"
                ));
            }
        }
    }
    Ok(())
}

fn check_name(at: &str, name: &str, scope: Scope) -> Result<(), KeyFileError> {
    if !is_key_name(name) {
        return fail(format!("{at}: \"{name}\" is not a key name"));
    }
    if name.starts_with(CUSTOM_PREFIX) {
        return fail(format!(
            "{at}.{name}: keys starting with \"{CUSTOM_PREFIX}\" are custom keys and cannot be listed"
        ));
    }
    if is_reserved(name, scope) {
        return fail(format!(
            "{at}.{name}: a key JoeDocs reserves or validates cannot be listed"
        ));
    }
    Ok(())
}

/// Whether `name` is written or validated by the server itself in `scope`.
/// Common keys reach both main files and sub-files, so they are checked
/// against both lists.
fn is_reserved(name: &str, scope: Scope) -> bool {
    let in_file = FILE_SERVER_OWNED.contains(&name)
        || KEY_IDS.contains(&name)
        || matches!(name, "tags" | "aliases");
    match scope {
        Scope::Main => SERVER_OWNED.contains(&name) || VALIDATED.contains(&name) || in_file,
        Scope::File => in_file,
    }
}

fn check_pattern(pattern: &str) -> Result<(), KeyFileError> {
    let valid = !pattern.is_empty()
        && !pattern.starts_with('/')
        && !pattern.ends_with('/')
        && !std::path::Path::new(pattern)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        && pattern.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.starts_with(super::RESERVED_MARK)
                && !part.chars().any(|c| {
                    c.is_control()
                        || matches!(
                            c,
                            '"' | '\\' | '<' | '>' | ':' | '|' | '?' | '#' | '^' | '[' | ']'
                        )
                })
        });
    if valid {
        Ok(())
    } else {
        fail(format!(
            "file pattern \"{pattern}\" must be a path inside the document's folder, without .md \
             (names starting with `~` are reserved for JoeDocs, its comments and approvals)"
        ))
    }
}

/// Whether `path` matches `pattern`, where `*` matches any characters
/// except `/`.
#[must_use]
pub fn pattern_matches(pattern: &str, path: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some((b'*', rest)) => {
                let mut i = 0;
                loop {
                    if go(rest, &s[i..]) {
                        return true;
                    }
                    if i == s.len() || s[i] == b'/' {
                        return false;
                    }
                    i += 1;
                }
            }
            Some((c, rest)) => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    go(pattern.as_bytes(), path.as_bytes())
}

/// A key's merged settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    /// What the key means (empty when no layer said).
    pub description: String,
    /// Whether a new document (or matching sub-file) must have it.
    pub required: bool,
    /// Whether an agent creating the document (or matching sub-file) must
    /// give it.
    pub required_from_agents: bool,
    /// The kind of value, when known.
    pub value: Option<ValueKind>,
    /// The values allowed; empty for any.
    pub values: Vec<Value>,
    /// Old names, refused with this key's name in the message.
    pub aliases: Vec<String>,
    /// The nearest layer that set any of it.
    pub layer: Layer,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Merged {
    spec: RuleSpec,
    layer: Option<Layer>,
}

type MergedSpecs = BTreeMap<String, Merged>;

fn merge_specs(into: &mut MergedSpecs, specs: &Specs, layer: Layer) {
    for (name, spec) in specs {
        let entry = into.entry(name.clone()).or_default();
        entry.spec.overlay(spec);
        entry.layer = Some(layer);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct MergedType {
    keys: MergedSpecs,
    files: IndexMap<String, MergedSpecs>,
    /// Each pattern's short form, the nearest layer's.
    short_forms: BTreeMap<String, ShortForm>,
    /// The patterns that supply keys, in the order keys are chosen: each
    /// takes its place at the first layer that gives it a `keys` table
    /// (even an empty one) or lists it without a short form (JD-138
    /// A-07), so a key file's patterns keep the order they had in 0.7.1.
    /// A pattern with a short form and no `keys` table in any layer is
    /// never here (A-01).
    key_order: IndexSet<String>,
}

impl MergedType {
    /// The first pattern in the key order that `path` matches: a pattern
    /// with a short form and no `keys` table in any layer is skipped
    /// (JD-138 AMD01-REQ-01), so the next match supplies the keys.
    fn key_pattern(&self, path: &str) -> Option<(&String, &MergedSpecs)> {
        self.key_order
            .iter()
            .find(|pattern| pattern_matches(pattern, path))
            .and_then(|pattern| self.files.get_key_value(pattern))
    }
}

/// The keys allowed in one place: a main file of a type, or a sub-file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
    /// The keys, by name.
    pub keys: BTreeMap<String, Rule>,
    /// Old names, mapped to the key that replaced them.
    pub aliases: BTreeMap<String, String>,
}

impl Rules {
    /// The rule for `name`, if it is listed.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Rule> {
        self.keys.get(name)
    }

    /// The key that replaced the old name `name`, if it is one.
    #[must_use]
    pub fn replacement(&self, name: &str) -> Option<&str> {
        self.aliases.get(name).map(String::as_str)
    }
}

/// The merged key list of one project (or of the server, without a
/// project layer).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyList {
    common: MergedSpecs,
    types: BTreeMap<String, MergedType>,
}

impl KeyList {
    /// The built-in list alone.
    ///
    /// # Errors
    ///
    /// Returns [`KeyFileError`] when the built-in list breaks a rule, which
    /// a unit test rules out.
    pub fn built_in() -> Result<Self, KeyFileError> {
        Self::merge(&[(Layer::BuiltIn, &KeyFile::parse(BUILT_IN)?)])
    }

    /// Merges `layers`, farthest first, and checks the result: an alias
    /// must not be a listed key, nor an alias of two keys, in any place.
    ///
    /// # Errors
    ///
    /// Returns the first broken rule.
    pub fn merge(layers: &[(Layer, &KeyFile)]) -> Result<Self, KeyFileError> {
        let mut list = Self::default();
        for (layer, file) in layers {
            merge_specs(&mut list.common, &file.keys, *layer);
            for (doc_type, spec) in &file.types {
                let merged = list.types.entry(doc_type.clone()).or_default();
                merge_specs(&mut merged.keys, &spec.keys, *layer);
                for (pattern, file_spec) in &spec.files {
                    let specs = merged.files.entry(pattern.clone()).or_default();
                    if let Some(keys) = &file_spec.keys {
                        merge_specs(specs, keys, *layer);
                    }
                    if file_spec.keys.is_some() || file_spec.short_form.is_none() {
                        merged.key_order.insert(pattern.clone());
                    }
                    if let Some(short_form) = &file_spec.short_form {
                        merged
                            .short_forms
                            .insert(pattern.clone(), short_form.clone());
                    }
                }
            }
        }
        list.check()?;
        Ok(list)
    }

    fn check(&self) -> Result<(), KeyFileError> {
        for doc_type in self.types.keys() {
            let forms = self.short_forms(doc_type);
            for (i, (pattern, short_form)) in forms.iter().enumerate() {
                if let Some((other, _)) = forms[..i].iter().find(|(_, f)| f.form == short_form.form)
                {
                    return fail(format!(
                        "type {doc_type}: files \"{other}\" and \"{pattern}\" both have the short form {}",
                        short_form.form
                    ));
                }
            }
        }
        let mut places = vec![(
            "every file".to_owned(),
            Self::rules_from(&self.common, None),
        )];
        for (doc_type, merged) in &self.types {
            places.push((
                format!("type {doc_type}"),
                Self::rules_from(&self.common, Some(&merged.keys)),
            ));
            for (pattern, specs) in &merged.files {
                places.push((
                    format!("type {doc_type}, files \"{pattern}\""),
                    Self::rules_from(&self.common, Some(specs)),
                ));
            }
        }
        for (place, rules) in &places {
            let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
            for (name, rule) in &rules.keys {
                for alias in &rule.aliases {
                    if rules.keys.contains_key(alias) {
                        return fail(format!(
                            "{place}: \"{alias}\" is both a key and an alias of \"{name}\""
                        ));
                    }
                    if let Some(other) = seen.insert(alias, name) {
                        return fail(format!(
                            "{place}: \"{alias}\" is an alias of both \"{other}\" and \"{name}\""
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn rules_from(common: &MergedSpecs, scoped: Option<&MergedSpecs>) -> Rules {
        let mut merged = common.clone();
        if let Some(scoped) = scoped {
            for (name, nearer) in scoped {
                let entry = merged.entry(name.clone()).or_default();
                entry.spec.overlay(&nearer.spec);
                entry.layer = entry.layer.max(nearer.layer);
            }
        }
        let mut rules = Rules::default();
        for (name, Merged { spec, layer }) in merged {
            if spec.allowed == Some(false) {
                continue;
            }
            let aliases = spec.aliases.clone().unwrap_or_default();
            for alias in &aliases {
                rules.aliases.insert(alias.clone(), name.clone());
            }
            rules.keys.insert(
                name,
                Rule {
                    description: spec.description.clone().unwrap_or_default(),
                    required: spec.required.unwrap_or(false),
                    required_from_agents: spec.required_from_agents.unwrap_or(false),
                    value: spec.value,
                    values: spec.values.clone().unwrap_or_default(),
                    aliases,
                    layer: layer.unwrap_or(Layer::BuiltIn),
                },
            );
        }
        rules
    }

    /// Whether `name` is a key in any place: of every file, of a type's main
    /// file, or of a pattern of its sub-files.
    #[must_use]
    pub fn names(&self, name: &str) -> bool {
        self.common.contains_key(name)
            || self.types.values().any(|t| {
                t.keys.contains_key(name) || t.files.values().any(|specs| specs.contains_key(name))
            })
    }

    /// The keys allowed in the main file of a document of `doc_type`
    /// (`file` `None`), or in its sub-file at `file` (its path inside the
    /// folder, without `.md`).
    #[must_use]
    pub fn rules_for(&self, doc_type: &str, file: Option<&str>) -> Rules {
        let merged = self.types.get(doc_type);
        let scoped = match file {
            None => merged.map(|t| &t.keys),
            Some(path) => merged.and_then(|t| t.key_pattern(path).map(|(_, specs)| specs)),
        };
        Self::rules_from(&self.common, scoped)
    }

    /// The first sub-file pattern of `doc_type` that `file` matches, the
    /// one whose short form names it. Its keys may come from a later
    /// pattern: see [`KeyList::key_pattern_for`].
    #[must_use]
    pub fn pattern_for(&self, doc_type: &str, file: &str) -> Option<&str> {
        self.types.get(doc_type).and_then(|t| {
            t.files
                .keys()
                .find(|pattern| pattern_matches(pattern, file))
                .map(String::as_str)
        })
    }

    /// The sub-file pattern of `doc_type` whose keys [`KeyList::rules_for`]
    /// gives `file`: the first it matches in the key order, where a
    /// pattern counts from the first layer that gives it keys or lists it
    /// without a short form (JD-138 A-07), so a pattern with a short form
    /// and no `keys` table in any layer is skipped (AMD01-REQ-01).
    #[must_use]
    pub fn key_pattern_for(&self, doc_type: &str, file: &str) -> Option<&str> {
        self.types
            .get(doc_type)
            .and_then(|t| t.key_pattern(file))
            .map(|(pattern, _)| pattern.as_str())
    }

    /// The short forms of `doc_type`'s file patterns, in the patterns'
    /// order, with their pattern.
    #[must_use]
    pub fn short_forms(&self, doc_type: &str) -> Vec<(&str, &ShortForm)> {
        self.types
            .get(doc_type)
            .map(|t| {
                t.files
                    .keys()
                    .filter_map(|pattern| {
                        t.short_forms
                            .get(pattern)
                            .map(|form| (pattern.as_str(), form))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The files among `files` (a document of `doc_type`'s sub-file paths)
    /// that `name` names as a short form: those whose first matching
    /// pattern ([`KeyList::pattern_for`]) is the form's and whose name
    /// matches its file with the digits as written. `None` when `name` fits
    /// no short form of the type.
    #[must_use]
    pub fn short_form_files<'f>(
        &self,
        doc_type: &str,
        name: &str,
        files: &'f [String],
    ) -> Option<Vec<&'f str>> {
        let (pattern, form, digits) = self
            .short_forms(doc_type)
            .into_iter()
            .find_map(|(pattern, form)| form.digits(name).map(|d| (pattern, form, d)))?;
        Some(
            files
                .iter()
                .filter(|f| self.pattern_for(doc_type, f) == Some(pattern) && form.names(digits, f))
                .map(String::as_str)
                .collect(),
        )
    }

    /// The document types the list names.
    #[must_use]
    pub fn types(&self) -> Vec<&str> {
        self.types.keys().map(String::as_str).collect()
    }

    /// The sub-file patterns of `doc_type`, in order.
    #[must_use]
    pub fn patterns(&self, doc_type: &str) -> Vec<&str> {
        self.types
            .get(doc_type)
            .map(|t| t.files.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

/// One way a write breaks the key list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyProblem {
    /// The key at fault.
    pub key: String,
    /// The official key to use instead, when `key` is an old name.
    pub use_key: Option<String>,
    /// What is wrong, in a sentence.
    pub message: String,
}

impl std::fmt::Display for KeyProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Where a file sits, for messages: `a plans document`, `an issues
/// document`, or `file builder/steps of a plans document`.
#[must_use]
pub fn place(doc_type: &str, file: Option<&str>) -> String {
    let article = if doc_type.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    match file {
        None => format!("{article} {doc_type} document"),
        Some(path) => format!("file {path} of {article} {doc_type} document"),
    }
}

/// Checks a change of one file's custom front matter, `before` to
/// `after`, against `rules`. Only the keys the change sets (new, or with
/// another value) and removes are checked, so keys a file already carries
/// never stop an unrelated write (JD-124 REQ-05). When `creating`, every
/// required key must be present. Keys the server writes or validates itself
/// are left to their own checks (`main`: the main file's set, else a
/// sub-file's).
#[must_use]
pub fn check_change(
    rules: &Rules,
    place: &str,
    before: &Fields,
    after: &Fields,
    creating: bool,
    main: bool,
) -> Vec<KeyProblem> {
    let skipped = |key: &str| {
        if main {
            SERVER_OWNED.contains(&key) || VALIDATED.contains(&key)
        } else {
            FILE_SERVER_OWNED.contains(&key)
                || KEY_IDS.contains(&key)
                || matches!(key, "tags" | "aliases")
        }
    };
    let mut problems = Vec::new();
    for (key, value) in after {
        if skipped(key) || before.get(key) == Some(value) {
            continue;
        }
        if let Some(official) = rules.replacement(key) {
            problems.push(KeyProblem {
                key: key.clone(),
                use_key: Some(official.to_owned()),
                message: format!("\"{key}\" is an old name; use \"{official}\""),
            });
            continue;
        }
        if key.starts_with(CUSTOM_PREFIX) {
            continue;
        }
        let Some(rule) = rules.get(key) else {
            problems.push(KeyProblem {
                key: key.clone(),
                use_key: None,
                message: format!(
                    "\"{key}\" is not a front matter key for {place}; list_front_matter_keys lists them, and your own keys start with \"{CUSTOM_PREFIX}\""
                ),
            });
            continue;
        };
        if let Some(message) = value_problem(key, rule, value) {
            problems.push(KeyProblem {
                key: key.clone(),
                use_key: None,
                message,
            });
        }
    }
    for (key, rule) in &rules.keys {
        if !rule.required || skipped(key) {
            continue;
        }
        let removed = before.contains_key(key) && !after.contains_key(key);
        if removed {
            problems.push(KeyProblem {
                key: key.clone(),
                use_key: None,
                message: format!("\"{key}\" is required for {place}, so it cannot be removed"),
            });
        } else if creating && !after.contains_key(key) {
            problems.push(KeyProblem {
                key: key.clone(),
                use_key: None,
                message: format!("\"{key}\" is required for {place}"),
            });
        }
    }
    problems
}

/// The keys an agent creating `place` must give and left out, or left
/// blank, of the front matter `given` (JD-156 AMD01-REQ-06); a model credit
/// that is not text counts as left out (AMD02-REQ-04). A write by a
/// person is never asked, nor is a document already stored, so this is
/// apart from [`check_change`], which `joedocs check` runs too. A missing
/// key that is `required` of everyone is left to that check.
#[must_use]
pub fn missing_from_agent(rules: &Rules, place: &str, given: &Fields) -> Vec<KeyProblem> {
    let blank = |key: &str, rule: &Rule, value: &Value| match value.as_str() {
        Some(text) => text.trim().is_empty(),
        None => is_model_credit(key, rule),
    };
    rules
        .keys
        .iter()
        .filter(|(key, rule)| {
            rule.required_from_agents
                && given
                    .get(key.as_str())
                    .map_or(!rule.required, |value| blank(key, rule, value))
        })
        .map(|(key, rule)| KeyProblem {
            key: key.clone(),
            use_key: None,
            message: if is_model_credit(key, rule) {
                format!(
                    "\"{key}\" is required for {place}: name your model and effort, such as \"claude opus 5.5/high\", or enter \"unknown\" if you do not have the information"
                )
            } else {
                format!("\"{key}\" is required from agents for {place}")
            },
        })
        .collect()
}

/// Whether `key` names a model in words: it ends in `_model`, and no key
/// file gives it another kind of value.
fn is_model_credit(key: &str, rule: &Rule) -> bool {
    key.ends_with("_model")
        && matches!(rule.value, None | Some(ValueKind::String))
        && rule.values.iter().all(Value::is_string)
}

fn value_problem(key: &str, rule: &Rule, value: &Value) -> Option<String> {
    let is_id = |v: &Value| {
        v.as_str()
            .is_some_and(|text| text.parse::<super::DocumentId>().is_ok())
    };
    let fits = match rule.value {
        None => true,
        Some(ValueKind::String) => value.is_string(),
        Some(ValueKind::Number) => value.is_number(),
        Some(ValueKind::Boolean) => value.is_boolean(),
        Some(ValueKind::List) => value.is_array(),
        Some(ValueKind::Id) => is_id(value),
        Some(ValueKind::Ids) => value.as_array().is_some_and(|list| list.iter().all(is_id)),
    };
    if !fits {
        let wanted = match rule.value {
            Some(ValueKind::String) => "text",
            Some(ValueKind::Number) => "a number",
            Some(ValueKind::Boolean) => "true or false",
            Some(ValueKind::List) => "a list",
            Some(ValueKind::Id) => "a document ID, such as JD-42",
            Some(ValueKind::Ids) => "a list of document IDs, such as [JD-42]",
            None => "",
        };
        return Some(format!("\"{key}\" must be {wanted}"));
    }
    if rule.values.is_empty() {
        return None;
    }
    let items: Vec<&Value> = match value {
        Value::Array(list) => list.iter().collect(),
        other => vec![other],
    };
    let allowed = |item: &Value| rule.values.iter().any(|v| v == item);
    if items.into_iter().all(allowed) {
        None
    } else {
        let names: Vec<String> = rule
            .values
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect();
        Some(format!("\"{key}\" must be one of: {}", names.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NONE: Vec<KeyProblem> = Vec::new();

    #[test]
    fn the_pattern_a_file_uses_is_the_first_it_matches() {
        let list = KeyList::built_in().unwrap();
        assert_eq!(list.pattern_for("plans", "builder/log"), Some("builder/*"));
        assert_eq!(list.pattern_for("research", "sources/a"), Some("sources/*"));
        assert_eq!(list.pattern_for("research", "other"), Some("*"));
        assert_eq!(list.pattern_for("plans", "elsewhere/x"), None);
        assert_eq!(list.pattern_for("recipes", "x"), None);
    }

    fn file(text: &str) -> KeyFile {
        KeyFile::parse(text).unwrap()
    }

    #[test]
    fn git_origins_are_https_or_ssh_without_secrets() {
        for allowed in [
            "https://github.com/joelee/joedocs-mcp.git",
            "https://git.example.com:8443/team/repo",
            "ssh://git@github.com/joelee/joedocs-mcp.git",
            "ssh://github.com:2222/joelee/repo.git",
            "git@github.com:joelee/joedocs-mcp.git",
            "github.com:joelee/repo",
        ] {
            assert_eq!(check_git_origin(allowed), Ok(()), "{allowed}");
        }
        for (refused, why) in [
            ("http://github.com/a/b", "https or ssh"),
            ("git://github.com/a/b", "https or ssh"),
            ("file:///srv/repo.git", "https or ssh"),
            ("/srv/repo.git", "https or ssh"),
            ("https://user:token@github.com/a/b", "user information"),
            ("https://ghp_abc123@github.com/a/b", "user information"),
            ("ssh://git:secret@github.com/a/b", "password"),
            ("git:secret@github.com:a/b", "password"),
            ("https:///a/b", "host"),
            ("https://github.com", "path"),
            ("git@github.com:", "path"),
            ("https://github.com/a b", "space"),
            ("", "empty"),
            ("https://github.com/a/b.git?token=x", "query or fragment"),
            ("https://github.com/a/b#x", "query or fragment"),
            ("https://github.com?x=1/a/b", "query or fragment"),
            ("ssh://git@github.com/a/b?x", "query or fragment"),
            ("git@github.com:a/b?x", "query or fragment"),
            ("github.com:a/b#token", "query or fragment"),
        ] {
            let message = check_git_origin(refused).unwrap_err();
            assert!(message.contains(why), "{refused}: {message}");
            assert!(
                !message.contains("token=") && !message.contains("#x"),
                "{message}"
            );
        }
    }

    #[test]
    fn project_fields_live_in_a_key_file_and_are_checked() {
        let parsed = file(
            "version = 1\n[project]\ngit_origin = \"git@github.com:a/b.git\"\nagent_profile = \"Rust, careful\"\n",
        );
        assert_eq!(
            parsed.project.git_origin.as_deref(),
            Some("git@github.com:a/b.git")
        );
        assert_eq!(
            parsed.project.agent_profile.as_deref(),
            Some("Rust, careful")
        );
        assert!(
            error("version = 1\n[project]\ngit_origin = \"http://x/y\"").contains("git_origin")
        );
        assert!(error("version = 1\n[project]\nagent_profile = \"a\\nb\"").contains("one line"));
        assert!(error("version = 1\n[project]\ncolour = \"red\"").starts_with("invalid key file"));
    }

    fn error(text: &str) -> String {
        KeyFile::parse(text).unwrap_err().0
    }

    #[test]
    fn the_built_in_list_parses_and_merges() {
        let list = KeyList::built_in().unwrap();
        assert!(list.types().contains(&"plans"));
        let plans = list.rules_for("plans", None);
        assert!(plans.get("target_version").is_some());
        assert_eq!(plans.replacement("target_release"), Some("target_version"));
        let item = list.rules_for("notes", Some("items/x"));
        assert!(item.get("state").is_some_and(|r| !r.required));
        assert!(item.get("kind").is_some());
        assert!(list.rules_for("notes", Some("brief")).get("kind").is_some());
        assert!(list.rules_for("notes", None).get("state").is_some());
    }

    #[test]
    fn every_built_in_key_has_a_description() {
        let list = KeyList::built_in().unwrap();
        let mut places = vec![list.rules_for("none", None)];
        for doc_type in list.types() {
            places.push(list.rules_for(doc_type, None));
            for pattern in list.patterns(doc_type) {
                places.push(list.rules_for(doc_type, Some(&pattern.replace('*', "x"))));
            }
        }
        for rules in places {
            for (name, rule) in &rules.keys {
                assert!(!rule.description.is_empty(), "{name} has no description");
                assert_eq!(rule.layer, Layer::BuiltIn);
            }
        }
    }

    #[test]
    fn the_built_in_list_names_every_default_type() {
        let list = KeyList::built_in().unwrap();
        for doc_type in [
            "home", "plans", "ideas", "issues", "reviews", "research", "specs", "notes",
        ] {
            assert!(list.types().contains(&doc_type), "{doc_type}");
        }
    }

    #[test]
    fn only_version_1_is_read() {
        assert!(error("version = 2").contains("version 2 is not supported"));
        assert!(error("").contains("invalid key file"));
        file("version = 1");
    }

    #[test]
    fn unknown_fields_are_refused() {
        assert!(error("version = 1\nnote = \"x\"").contains("invalid key file"));
        assert!(error("version = 1\n[keys.a]\ncolour = \"red\"").contains("invalid key file"));
        assert!(error("version = 1\n[keys.a]\nvalue = \"text\"").contains("invalid key file"));
    }

    #[test]
    fn custom_keys_cannot_be_listed() {
        let message = error("version = 1\n[keys.x_note]\ndescription = \"n\"");
        assert!(message.contains("keys.x_note"), "{message}");
        assert!(message.contains("custom keys"), "{message}");
        assert!(error("version = 1\n[types.plans.keys.x_a]\nrequired = true").contains("custom"));
    }

    #[test]
    fn an_x_name_may_be_an_alias_of_a_promoted_key() {
        let f = file("version = 1\n[keys.note]\ndescription = \"n\"\naliases = [\"x_note\"]");
        let list = KeyList::merge(&[(Layer::Server, &f)]).unwrap();
        assert_eq!(
            list.rules_for("plans", None).replacement("x_note"),
            Some("note")
        );
    }

    #[test]
    fn reserved_and_validated_keys_cannot_be_listed() {
        for name in [
            "id",
            "revision",
            "updated_by_key",
            "status",
            "tags",
            "aliases",
            "document",
        ] {
            let text = format!("version = 1\n[keys.{name}]\ndescription = \"d\"");
            assert!(error(&text).contains("reserves"), "{name}");
        }
        assert!(error("version = 1\n[keys.a]\naliases = [\"title\"]").contains("reserves"));
    }

    #[test]
    fn the_provenance_keys_cannot_be_listed() {
        for name in ["status_changed", "status_changed_by"] {
            let text = format!("version = 1\n[keys.{name}]\ndescription = \"d\"");
            assert!(error(&text).contains("reserves"), "{name}");
        }
    }

    #[test]
    fn a_sub_file_may_list_status_and_title() {
        let f = file(
            "version = 1\n[types.plans.files.\"amendments/*\".keys.status]\ndescription = \"s\"\n\
             [types.research.files.\"sources/*\".keys.title]\ndescription = \"t\"",
        );
        let list = KeyList::merge(&[(Layer::BuiltIn, &f)]).unwrap();
        assert!(
            list.rules_for("plans", Some("amendments/01-x"))
                .get("status")
                .is_some()
        );
        assert!(
            list.rules_for("research", Some("sources/S-001"))
                .get("title")
                .is_some()
        );
        assert!(
            error("version = 1\n[types.plans.files.\"a/*\".keys.revision]\ndescription = \"r\"")
                .contains("reserves")
        );
    }

    #[test]
    fn bad_names_patterns_and_values_are_refused() {
        assert!(
            error("version = 1\n[keys.\"-a\"]\ndescription = \"d\"").contains("not a key name")
        );
        assert!(error("version = 1\n[keys.a]\naliases = [\"a\"]").contains("its own alias"));
        assert!(error("version = 1\n[keys.a]\naliases = [\"b c\"]").contains("not a key name"));
        assert!(error("version = 1\n[types.Plans.keys.a]\ndescription = \"d\"").contains("slug"));
        for pattern in ["/a", "a/", "a.md", ".a/*", "a//b", "a?"] {
            let text =
                format!("version = 1\n[types.plans.files.\"{pattern}\".keys.a]\nrequired = true");
            assert!(error(&text).contains("file pattern"), "{pattern}");
        }
        assert!(error("version = 1\n[keys.a]\nvalues = [[1]]").contains("values must be"));
    }

    #[test]
    fn nearer_layers_win_field_by_field() {
        let built_in = file(
            "version = 1\n[keys.kind]\ndescription = \"base\"\nvalue = \"string\"\nvalues = [\"a\", \"b\"]",
        );
        let server = file("version = 1\n[keys.kind]\nrequired = true");
        let project = file("version = 1\n[keys.kind]\nvalues = [\"c\"]");
        let list = KeyList::merge(&[
            (Layer::BuiltIn, &built_in),
            (Layer::Server, &server),
            (Layer::Project, &project),
        ])
        .unwrap();
        let rules = list.rules_for("notes", None);
        let rule = rules.get("kind").unwrap();
        assert_eq!(rule.description, "base");
        assert!(rule.required);
        assert_eq!(rule.value, Some(ValueKind::String));
        assert_eq!(rule.values, vec![Value::from("c")]);
        assert_eq!(rule.layer, Layer::Project);
    }

    #[test]
    fn a_type_section_overrides_the_common_keys_for_that_type_only() {
        let f = file(
            "version = 1\n[keys.repository]\ndescription = \"r\"\n\
             [types.issues.keys.repository]\nrequired = true",
        );
        let list = KeyList::merge(&[(Layer::BuiltIn, &f)]).unwrap();
        assert!(
            list.rules_for("issues", None)
                .get("repository")
                .unwrap()
                .required
        );
        assert!(
            !list
                .rules_for("plans", None)
                .get("repository")
                .unwrap()
                .required
        );
        let issue = list.rules_for("issues", None);
        assert_eq!(issue.get("repository").unwrap().description, "r");
    }

    #[test]
    fn allowed_false_takes_a_key_away_and_a_nearer_layer_can_give_it_back() {
        let built_in = file("version = 1\n[keys.decided_by]\ndescription = \"d\"");
        let server = file("version = 1\n[types.plans.keys.decided_by]\nallowed = false");
        let list =
            KeyList::merge(&[(Layer::BuiltIn, &built_in), (Layer::Server, &server)]).unwrap();
        assert!(list.rules_for("plans", None).get("decided_by").is_none());
        assert!(list.rules_for("ideas", None).get("decided_by").is_some());
        let project = file("version = 1\n[types.plans.keys.decided_by]\nallowed = true");
        let list = KeyList::merge(&[
            (Layer::BuiltIn, &built_in),
            (Layer::Server, &server),
            (Layer::Project, &project),
        ])
        .unwrap();
        assert!(list.rules_for("plans", None).get("decided_by").is_some());
    }

    #[test]
    fn sub_files_get_the_first_matching_pattern_and_the_common_keys() {
        let f = file(
            "version = 1\n[keys.related]\ndescription = \"r\"\n\
             [types.plans.keys.plan_kind]\ndescription = \"p\"\n\
             [types.plans.files.\"builder/*\".keys.role]\ndescription = \"first\"\n\
             [types.plans.files.\"*/*\".keys.other]\ndescription = \"second\"",
        );
        let list = KeyList::merge(&[(Layer::BuiltIn, &f)]).unwrap();
        let builder = list.rules_for("plans", Some("builder/steps"));
        assert!(builder.get("role").is_some());
        assert!(builder.get("other").is_none());
        assert!(builder.get("related").is_some());
        assert!(builder.get("plan_kind").is_none());
        let none = list.rules_for("plans", Some("notes"));
        assert_eq!(none.keys.keys().collect::<Vec<_>>(), vec!["related"]);
        assert!(list.rules_for("plans", Some("x/y")).get("other").is_some());
    }

    #[test]
    fn pattern_order_is_the_file_order_not_alphabetical() {
        let f = file(
            "version = 1\n[types.plans.files.\"z/*\".keys.a]\ndescription = \"a\"\n\
             [types.plans.files.\"*\".keys.b]\ndescription = \"b\"\n\
             [types.plans.files.\"m/*\".keys.c]\ndescription = \"c\"",
        );
        let list = KeyList::merge(&[(Layer::BuiltIn, &f)]).unwrap();
        assert_eq!(list.patterns("plans"), vec!["z/*", "*", "m/*"]);
    }

    #[test]
    fn star_stops_at_a_slash() {
        assert!(pattern_matches("items/*", "items/a-b"));
        assert!(!pattern_matches("items/*", "items/a/b"));
        assert!(pattern_matches("*", "brief"));
        assert!(!pattern_matches("*", "a/b"));
        assert!(pattern_matches("critique/*-*", "critique/sceptic-2"));
        assert!(pattern_matches("report", "report"));
        assert!(!pattern_matches("report", "reports"));
    }

    #[test]
    fn an_alias_must_not_be_a_key_or_shared_in_one_place() {
        let both = file(
            "version = 1\n[keys.a]\ndescription = \"a\"\naliases = [\"b\"]\n[keys.b]\ndescription = \"b\"",
        );
        let message = KeyList::merge(&[(Layer::BuiltIn, &both)]).unwrap_err().0;
        assert!(message.contains("both a key and an alias"), "{message}");
        let shared = file(
            "version = 1\n[keys.a]\ndescription = \"a\"\naliases = [\"old\"]\n\
             [types.notes.keys.b]\ndescription = \"b\"\naliases = [\"old\"]",
        );
        let message = KeyList::merge(&[(Layer::BuiltIn, &shared)]).unwrap_err().0;
        assert!(message.contains("alias of both"), "{message}");
        // In different places, the same old name may point to different keys.
        let apart = file(
            "version = 1\n[types.plans.keys.a]\ndescription = \"a\"\naliases = [\"old\"]\n\
             [types.notes.keys.b]\ndescription = \"b\"\naliases = [\"old\"]",
        );
        KeyList::merge(&[(Layer::BuiltIn, &apart)]).unwrap();
    }

    #[test]
    fn a_project_alias_that_names_a_built_in_key_is_refused() {
        let built_in = file(
            "version = 1\n[keys.target_version]\ndescription = \"t\"\n[keys.target]\ndescription = \"x\"",
        );
        let project = file("version = 1\n[keys.target_version]\naliases = [\"target\"]");
        let message = KeyList::merge(&[(Layer::BuiltIn, &built_in), (Layer::Project, &project)])
            .unwrap_err()
            .0;
        assert!(message.contains("both a key and an alias"), "{message}");
    }
    fn fm(value: serde_json::Value) -> Fields {
        match value {
            Value::Object(map) => map.into_iter().collect(),
            _ => Fields::new(),
        }
    }

    fn problems(
        doc_type: &str,
        file: Option<&str>,
        before: Value,
        after: Value,
        creating: bool,
    ) -> Vec<KeyProblem> {
        let list = KeyList::built_in().unwrap();
        let rules = list.rules_for(doc_type, file);
        check_change(
            &rules,
            &place(doc_type, file),
            &fm(before),
            &fm(after),
            creating,
            file.is_none(),
        )
    }

    #[test]
    fn unknown_keys_are_refused_and_x_keys_allowed() {
        let found = problems(
            "plans",
            None,
            json!({}),
            json!({"colour": "red", "x_colour": "red"}),
            false,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "colour");
        assert!(found[0].message.contains("list_front_matter_keys"));
        assert!(found[0].message.contains("a plans document"));
        assert_eq!(place("issues", None), "an issues document");
    }

    #[test]
    fn an_old_name_is_refused_naming_the_official_key() {
        let found = problems(
            "reviews",
            None,
            json!({}),
            json!({"related_plan": ["JD-1"]}),
            false,
        );
        assert_eq!(found[0].use_key.as_deref(), Some("related_plans"));
        let promoted =
            file("version = 1\n[keys.team]\ndescription = \"t\"\naliases = [\"x_team\"]");
        let list = KeyList::merge(&[(Layer::BuiltIn, &promoted)]).unwrap();
        let rules = list.rules_for("notes", None);
        let found = check_change(
            &rules,
            "here",
            &Fields::new(),
            &fm(json!({"x_team": "a"})),
            false,
            true,
        );
        assert_eq!(found[0].use_key.as_deref(), Some("team"));
    }

    #[test]
    fn values_are_checked_against_value_and_values() {
        for (key, value) in [
            ("build_ready", json!("yes")),
            ("steps_count", json!("3")),
            ("previous_plan", json!("plan 3")),
            ("source_ideas", json!(["JD-1", "nope"])),
            ("plan_kind", json!("other")),
            ("sources", json!("https://x")),
        ] {
            let found = problems("plans", None, json!({}), json!({key: value}), false);
            assert_eq!(found.len(), 1, "{key}");
            assert!(
                found[0].message.starts_with(&format!("\"{key}\" must be")),
                "{}",
                found[0].message
            );
        }
        let fine = json!({"build_ready": true, "steps_count": 3, "previous_plan": "JD-3",
            "source_ideas": ["JD-1"], "plan_kind": "initial", "sources": ["https://x"],
            "related": ["JD-7", "src/lib.rs"], "target_version": "0.7.0"});
        assert_eq!(problems("plans", None, json!({}), fine, false), NONE);
    }

    #[test]
    fn briefs_have_attention_and_plans_cite_briefs() {
        // JD-141 D-10.
        assert_eq!(
            problems(
                "briefs",
                None,
                json!({}),
                json!({"attention": "Read me"}),
                false
            ),
            NONE
        );
        assert_eq!(
            problems(
                "plans",
                None,
                json!({}),
                json!({"source_briefs": ["JD-4"]}),
                false
            ),
            NONE
        );
        let found = problems(
            "plans",
            None,
            json!({}),
            json!({"source_briefs": ["brief"]}),
            false,
        );
        assert_eq!(found.len(), 1);
        assert!(
            found[0].message.starts_with("\"source_briefs\" must be"),
            "{}",
            found[0].message
        );
    }

    #[test]
    fn a_plans_main_file_has_a_numeric_amendment_key() {
        let found = problems("plans", None, json!({}), json!({"amendment": "01"}), false);
        assert_eq!(found.len(), 1);
        assert!(
            found[0]
                .message
                .starts_with("\"amendment\" must be a number"),
            "{}",
            found[0].message
        );
        assert_eq!(
            problems("plans", None, json!({}), json!({"amendment": 2}), false),
            NONE
        );
    }

    #[test]
    fn only_keys_the_write_sets_are_checked() {
        let before = json!({"legacy": 1, "x_old": 2, "related_plan": "JD-1"});
        let mut after = before.clone();
        after["confidence"] = json!("high");
        assert_eq!(problems("plans", None, before.clone(), after, false), NONE);
        let found = problems("plans", None, before, json!({"legacy": 2}), false);
        assert_eq!(
            found.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(),
            ["legacy"]
        );
    }

    #[test]
    fn required_keys_on_creation_and_removal() {
        let found = problems("issues", None, json!({}), json!({"kind": "bug"}), true);
        let keys: Vec<&str> = found.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["found_in", "reported_by", "repository", "severity"]);
        let full = json!({"kind": "bug", "severity": "low", "repository": "o/r",
            "found_in": "0.6.9", "reported_by": "user"});
        assert_eq!(
            problems("issues", None, json!({}), full.clone(), true),
            NONE
        );
        let mut less = full.clone();
        less.as_object_mut().unwrap().remove("severity");
        let found = problems("issues", None, full, less, false);
        assert!(
            found[0].message.contains("cannot be removed"),
            "{}",
            found[0].message
        );
    }

    #[test]
    fn reserved_keys_are_left_to_their_own_checks() {
        let credit = json!({"updated_by_key": "k", "created_by_key": "k"});
        assert_eq!(
            problems("plans", Some("builder/log"), json!({}), credit, false),
            NONE
        );
        assert!(
            error("version = 1\n[types.plans.files.\"a/*\".keys.updated_by_key]\nrequired = true")
                .contains("reserves")
        );
        let after = json!({"tags": ["a"], "aliases": ["b"], "created_by_key": "k"});
        assert_eq!(problems("plans", None, json!({}), after, true), NONE);
        let found = problems(
            "plans",
            Some("builder/log"),
            json!({}),
            json!({"status": "done"}),
            false,
        );
        assert_eq!(found[0].key, "status");
        assert!(
            found[0]
                .message
                .contains("file builder/log of a plans document")
        );
        assert_eq!(
            problems(
                "plans",
                Some("amendments/01-x"),
                json!({}),
                json!({"status": "done"}),
                false
            ),
            NONE
        );
    }

    // --- Short forms (JD-138 D-14) ------------------------------------------

    fn files(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn the_built_in_short_forms_name_the_skills_numbered_files() {
        let list = KeyList::built_in().unwrap();
        let forms = |doc_type: &str| -> Vec<(String, String, String)> {
            list.short_forms(doc_type)
                .into_iter()
                .map(|(pattern, form)| (pattern.to_owned(), form.form.clone(), form.file.clone()))
                .collect()
        };
        let row = |p: &str, f: &str, n: &str| (p.to_owned(), f.to_owned(), n.to_owned());
        assert_eq!(forms("plans"), [row("amendments/*", "AMD{n}", "{n}-*")]);
        assert_eq!(
            forms("research"),
            [
                row("sources/*", "S-{n}", "S-{n}-*"),
                row("notes/*", "RQ-{n}", "RQ-{n}"),
                row("responses/*", "R{n}", "R{n}"),
                row("amendments/*", "AMD{n}", "{n}-*"),
            ]
        );
        assert_eq!(forms("ideas"), []);
        assert_eq!(forms("notes"), []);
        // Every file keeps the keys it had: a research amendment gets only
        // the keys for every file; its first match is the short form's
        // pattern, which supplies no keys.
        assert_eq!(
            list.pattern_for("research", "amendments/01-x"),
            Some("amendments/*")
        );
        let amendment = list.rules_for("research", Some("amendments/01-x"));
        let common = list.rules_for("research", Some("a/b/c"));
        assert_eq!(amendment, common);
        assert!(
            list.rules_for("plans", Some("amendments/01-x"))
                .get("source_reviews")
                .is_some()
        );
        assert_eq!(list.pattern_for("research", "other"), Some("*"));
    }

    /// The built-in list as research had it in 0.7.1: without the
    /// coordinator's `amendments/*` pattern, which only adds a short form.
    fn built_in_without_research_amendments() -> KeyFile {
        let table = "[types.research.files.\"amendments/*\"]\n\
                     short_form = { form = \"AMD{n}\", file = \"{n}-*\" }\n";
        assert!(BUILT_IN.contains(table));
        KeyFile::parse(&BUILT_IN.replace(table, "")).unwrap()
    }

    #[test]
    fn a_pattern_with_a_short_form_and_no_keys_never_supplies_keys() {
        // JD-138 AMD01-REQ-01 (JD-140 MED-01): a later research pattern
        // with keys gives a research amendment the keys it got in 0.7.1.
        let built_in = KeyFile::parse(BUILT_IN).unwrap();
        let then = built_in_without_research_amendments();
        for layer in [Layer::Server, Layer::Project] {
            for pattern in ["*/*", "amendments/0*"] {
                let extra = file(&format!(
                    "version = 1\n[types.research.files.\"{pattern}\".keys.team]\n\
                     required = true\nvalues = [\"a\", \"b\"]"
                ));
                let now = KeyList::merge(&[(Layer::BuiltIn, &built_in), (layer, &extra)]).unwrap();
                let old = KeyList::merge(&[(Layer::BuiltIn, &then), (layer, &extra)]).unwrap();
                for path in [
                    "amendments/01-scope",
                    "amendments/02-more",
                    "sources/S-001-a",
                    "brief",
                    "a/b",
                ] {
                    assert_eq!(
                        now.rules_for("research", Some(path)),
                        old.rules_for("research", Some(path)),
                        "{layer:?} {pattern} {path}"
                    );
                }
                let rules = now.rules_for("research", Some("amendments/01-scope"));
                let team = rules.get("team").unwrap();
                assert!(team.required);
                assert_eq!(team.values, vec![json!("a"), json!("b")]);
                assert_eq!(
                    now.key_pattern_for("research", "amendments/01-scope"),
                    Some(pattern)
                );
                // The short form still names the file by its own pattern.
                assert_eq!(
                    now.pattern_for("research", "amendments/01-scope"),
                    Some("amendments/*")
                );
                let research = files(&["amendments/01-scope", "brief"]);
                assert_eq!(
                    now.short_form_files("research", "AMD01", &research),
                    Some(vec!["amendments/01-scope"])
                );
            }
        }
        // A pattern given a `keys` table, even an empty one, is the file's.
        let empty = file(
            "version = 1\n[types.research.files.\"amendments/*\".keys]\n\
             [types.research.files.\"*/*\".keys.team]\ndescription = \"t\"",
        );
        let list =
            KeyList::merge(&[(Layer::BuiltIn, &built_in), (Layer::Project, &empty)]).unwrap();
        assert_eq!(
            list.key_pattern_for("research", "amendments/01-x"),
            Some("amendments/*")
        );
        let amendment = list.rules_for("research", Some("amendments/01-x"));
        assert!(amendment.get("team").is_none());
        assert_eq!(amendment, list.rules_for("research", Some("a/b/c")));
        // The built-in list alone: the keys for every file, and no pattern.
        let list = KeyList::built_in().unwrap();
        assert_eq!(list.key_pattern_for("research", "amendments/01-x"), None);
        assert_eq!(
            list.rules_for("research", Some("amendments/01-x")),
            list.rules_for("research", Some("a/b/c"))
        );
        // Every other built-in pattern is still its files' key pattern.
        for doc_type in list.types() {
            for pattern in list.patterns(doc_type) {
                let path = pattern.replace('*', "x");
                if (doc_type, pattern) != ("research", "amendments/*") {
                    assert_eq!(
                        list.key_pattern_for(doc_type, &path),
                        list.pattern_for(doc_type, &path),
                        "{doc_type} {path}"
                    );
                }
            }
        }
    }

    #[test]
    fn overlapping_research_patterns_keep_their_0_7_1_order() {
        // JD-138 AMD02-REQ-01 (JD-140 R2 MED-01, A-07): a pattern counts
        // for keys from the first layer that gives it keys or lists it
        // without a short form, so key files 0.7.1 accepted give every
        // file the keys it had then.
        const TEAM: &str = "[types.research.files.\"amendments/0*\".keys.team]\n\
                            required = true\nvalues = [\"a\", \"b\"]\n";
        const AREA: &str = "[types.research.files.\"amendments/*\".keys.area]\n\
                            values = [\"x\", \"y\"]\n";
        let built_in = KeyFile::parse(BUILT_IN).unwrap();
        let then = built_in_without_research_amendments();
        let one = |text: &str| file(&format!("version = 1\n{text}"));
        let cases: [(&str, Vec<(Layer, KeyFile)>); 4] = [
            (
                "1: amendments/0* then amendments/*",
                vec![(Layer::Project, one(&format!("{TEAM}{AREA}")))],
            ),
            (
                "2: amendments/0* on the server, amendments/* in the project",
                vec![(Layer::Server, one(TEAM)), (Layer::Project, one(AREA))],
            ),
            (
                "3: amendments/* then amendments/0*",
                vec![(Layer::Project, one(&format!("{AREA}{TEAM}")))],
            ),
            (
                "4: amendments/* with no keys and no short form, then */*",
                vec![(
                    Layer::Project,
                    one("[types.research.files.\"amendments/*\"]\n\
                         [types.research.files.\"*/*\".keys.team]\n\
                         required = true\nvalues = [\"a\", \"b\"]\n"),
                )],
            ),
        ];
        for (case, extra) in &cases {
            let layers = |base: &KeyFile| -> KeyList {
                let mut all = vec![(Layer::BuiltIn, base)];
                all.extend(extra.iter().map(|(layer, f)| (*layer, f)));
                KeyList::merge(&all).unwrap()
            };
            let (now, old) = (layers(&built_in), layers(&then));
            for path in [
                "amendments/01-scope",
                "amendments/10-scope",
                "amendments/x",
                "brief",
                "a/b",
            ] {
                assert_eq!(
                    now.rules_for("research", Some(path)),
                    old.rules_for("research", Some(path)),
                    "case {case}, {path}"
                );
                assert_eq!(
                    now.key_pattern_for("research", path),
                    old.key_pattern_for("research", path),
                    "case {case}, {path}"
                );
            }
            if case.starts_with('1') || case.starts_with('2') {
                let rules = now.rules_for("research", Some("amendments/01-scope"));
                let team = rules.get("team").unwrap();
                assert!(team.required, "case {case}");
                assert_eq!(team.values, vec![json!("a"), json!("b")], "case {case}");
                assert_eq!(
                    now.key_pattern_for("research", "amendments/01-scope"),
                    Some("amendments/0*"),
                    "case {case}"
                );
                assert_eq!(
                    now.key_pattern_for("research", "amendments/10-scope"),
                    Some("amendments/*"),
                    "case {case}"
                );
            }
            // Short forms and the listed patterns keep the order patterns
            // are first listed in (A-08).
            assert_eq!(
                now.pattern_for("research", "amendments/01-scope"),
                Some("amendments/*"),
                "case {case}"
            );
            let research = files(&["amendments/01-scope", "brief"]);
            assert_eq!(
                now.short_form_files("research", "AMD01", &research),
                Some(vec!["amendments/01-scope"]),
                "case {case}"
            );
            let mut listed = KeyList::built_in().unwrap().patterns("research").join(" ");
            for pattern in ["amendments/0*", "*/*"] {
                if extra
                    .iter()
                    .any(|(_, f)| f.types["research"].files.contains_key(pattern))
                {
                    listed.push(' ');
                    listed.push_str(pattern);
                }
            }
            assert_eq!(now.patterns("research").join(" "), listed, "case {case}");
        }
    }

    #[test]
    fn the_reference_key_file_example_takes_effect() {
        // JD-138 AMD01-REQ-05 (JD-140 LOW-01): every file key and short
        // form the documented example declares applies when it is merged
        // over the built-in list as a project's key file.
        let reference = include_str!("../../docs/reference/documents.md");
        let section = reference
            .split_once("#### Key files")
            .expect("docs/reference/documents.md has a Key files section")
            .1;
        let example = section
            .split_once("```toml\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .expect("the Key files section has a toml example")
            .0;
        let project = file(example);
        let built_in = KeyFile::parse(BUILT_IN).unwrap();
        let list =
            KeyList::merge(&[(Layer::BuiltIn, &built_in), (Layer::Project, &project)]).unwrap();
        let (mut keys, mut forms) = (0, 0);
        for (doc_type, spec) in &project.types {
            for (pattern, file_spec) in &spec.files {
                for name in file_spec.keys.iter().flatten().map(|(name, _)| name) {
                    let path = pattern.replace('*', "x");
                    let rule = list.rules_for(doc_type, Some(&path));
                    assert_eq!(
                        rule.get(name).map(|r| r.layer),
                        Some(Layer::Project),
                        "{doc_type} {pattern} {name}"
                    );
                    keys += 1;
                }
                if let Some(form) = &file_spec.short_form {
                    let name = form.file.replace(NUMBER, "7").replace('*', "x");
                    let path = match pattern.rsplit_once('/') {
                        Some((folder, _)) => format!("{folder}/{name}"),
                        None => name,
                    };
                    let files = vec![path.clone()];
                    assert_eq!(
                        list.short_form_files(doc_type, &form.form.replace(NUMBER, "7"), &files),
                        Some(vec![path.as_str()]),
                        "{doc_type} {pattern} {}",
                        form.form
                    );
                    forms += 1;
                }
            }
        }
        assert!(
            keys > 0 && forms > 0,
            "the example shows a file key and a short form"
        );
    }

    #[test]
    fn a_short_form_finds_files_by_its_digits_as_written() {
        let list = KeyList::built_in().unwrap();
        let plan = files(&[
            "amendments/01-x",
            "amendments/1-y",
            "amendments/10-z",
            "builder/log",
        ]);
        let found = |doc_type: &str, name: &str, files: &[String]| {
            list.short_form_files(doc_type, name, files)
                .map(|f| f.into_iter().map(str::to_owned).collect::<Vec<_>>())
        };
        assert_eq!(
            found("plans", "AMD01", &plan),
            Some(vec!["amendments/01-x".to_owned()])
        );
        assert_eq!(
            found("plans", "AMD1", &plan),
            Some(vec!["amendments/1-y".to_owned()])
        );
        assert_eq!(found("plans", "AMD2", &plan), Some(vec![]));
        assert_eq!(found("plans", "amd01", &plan), None);
        assert_eq!(found("plans", "AMD", &plan), None);
        assert_eq!(found("plans", "AMDx1", &plan), None);
        assert_eq!(found("ideas", "AMD01", &plan), None);
        let research = files(&[
            "sources/S-001-a-paper",
            "sources/S-0011-other",
            "notes/RQ-01",
            "notes/RQ-010",
            "responses/R1",
            "responses/R10",
            "amendments/02-more",
            "brief",
        ]);
        assert_eq!(
            found("research", "S-001", &research),
            Some(vec!["sources/S-001-a-paper".to_owned()])
        );
        assert_eq!(
            found("research", "RQ-01", &research),
            Some(vec!["notes/RQ-01".to_owned()])
        );
        assert_eq!(
            found("research", "R1", &research),
            Some(vec!["responses/R1".to_owned()])
        );
        assert_eq!(
            found("research", "AMD02", &research),
            Some(vec!["amendments/02-more".to_owned()])
        );
        // Two files with the same number are both found.
        let twice = files(&["amendments/01-a", "amendments/01-b"]);
        assert_eq!(found("plans", "AMD01", &twice).map(|f| f.len()), Some(2));
    }

    #[test]
    fn a_key_file_declares_short_forms_and_bad_ones_are_refused() {
        let f = file(
            "version = 1\n[types.notes.files.\"items/*\"]\n\
             short_form = { form = \"ITEM-{n}\", file = \"{n}-*\" }",
        );
        let list = KeyList::merge(&[(Layer::Project, &f)]).unwrap();
        assert_eq!(list.patterns("notes"), vec!["items/*"]);
        let items = files(&["items/7-tea", "items/8-cake"]);
        assert_eq!(
            list.short_form_files("notes", "ITEM-7", &items),
            Some(vec!["items/7-tea"])
        );
        // A pattern with a short form and no keys gives its files only the
        // keys for every file.
        assert!(list.rules_for("notes", Some("items/7-tea")).keys.is_empty());
        for (form, rule) in [
            ("{ form = \"AMD\", file = \"{n}-*\" }", "one {n}"),
            ("{ form = \"A{n}{n}\", file = \"{n}-*\" }", "one {n}"),
            ("{ form = \"amd{n}\", file = \"{n}-*\" }", "upper-case"),
            ("{ form = \"A2{n}\", file = \"{n}-*\" }", "upper-case"),
            ("{ form = \"A/{n}\", file = \"{n}-*\" }", "upper-case"),
            ("{ form = \"-{n}\", file = \"{n}-*\" }", "a letter"),
            (
                "{ form = \"ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFG{n}\", file = \"{n}-*\" }",
                "32 characters",
            ),
            ("{ form = \"A{n}\", file = \"*{n}\" }", "next to"),
            ("{ form = \"A{n}\", file = \"{n}*\" }", "next to"),
            ("{ form = \"A{n}\", file = \"0{n}-*\" }", "next to"),
            ("{ form = \"A{n}\", file = \"x-*\" }", "one {n}"),
            ("{ form = \"A{n}\", file = \"a/{n}\" }", "a file name"),
            ("{ form = \"A{n}\", file = \"\" }", "one {n}"),
        ] {
            let message = error(&format!(
                "version = 1\n[types.notes.files.\"items/*\"]\nshort_form = {form}"
            ));
            assert!(message.contains(rule), "{form}: {message}");
            assert!(
                message.contains("types.notes.files.\"items/*\".short_form"),
                "{form}: {message}"
            );
        }
        let unknown = error(
            "version = 1\n[types.notes.files.\"items/*\"]\n\
             short_form = { form = \"A{n}\", file = \"{n}\", colour = \"red\" }",
        );
        assert!(unknown.starts_with("invalid key file"), "{unknown}");
    }

    #[test]
    fn two_patterns_of_a_type_cannot_share_a_form() {
        let in_one = error(
            "version = 1\n[types.notes.files.\"a/*\"]\nshort_form = { form = \"X{n}\", file = \"{n}\" }\n\
             [types.notes.files.\"b/*\"]\nshort_form = { form = \"X{n}\", file = \"{n}-*\" }",
        );
        assert!(
            in_one.contains("\"a/*\"") && in_one.contains("\"b/*\""),
            "{in_one}"
        );
        assert!(in_one.contains("X{n}"), "{in_one}");
        // Across layers, after merging: a project form clashing with a
        // built-in one.
        let project = file(
            "version = 1\n[types.plans.files.\"fixes/*\"]\n\
             short_form = { form = \"AMD{n}\", file = \"{n}\" }",
        );
        let built_in = KeyFile::parse(BUILT_IN).unwrap();
        let merged =
            KeyList::merge(&[(Layer::BuiltIn, &built_in), (Layer::Project, &project)]).unwrap_err();
        assert!(
            merged.0.contains("\"amendments/*\"") && merged.0.contains("\"fixes/*\""),
            "{merged}"
        );
    }

    #[test]
    fn a_nearer_layer_replaces_a_farther_short_form() {
        let built_in = KeyFile::parse(BUILT_IN).unwrap();
        let server = file(
            "version = 1\n[types.plans.files.\"amendments/*\"]\n\
             short_form = { form = \"FIX{n}\", file = \"{n}-*\" }",
        );
        let list =
            KeyList::merge(&[(Layer::BuiltIn, &built_in), (Layer::Server, &server)]).unwrap();
        let plan = files(&["amendments/01-x"]);
        assert_eq!(list.short_form_files("plans", "AMD01", &plan), None);
        assert_eq!(
            list.short_form_files("plans", "FIX01", &plan),
            Some(vec!["amendments/01-x"])
        );
        // The pattern's keys are kept.
        assert!(
            list.rules_for("plans", Some("amendments/01-x"))
                .get("source_reviews")
                .is_some()
        );
    }
}
