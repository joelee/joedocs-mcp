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

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

use super::front_matter::{FILE_SERVER_OWNED, SERVER_OWNED, VALIDATED, is_key_name};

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

/// The keys of the sub-files matching one pattern.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSpec {
    /// The keys, by name.
    #[serde(default)]
    pub keys: Specs,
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
}

impl KeyFile {
    /// Parses and checks a key file's text.
    ///
    /// # Errors
    ///
    /// Returns [`KeyFileError`] when the text is not TOML in this format,
    /// has another version, or breaks a naming rule (see [`KeyFile::check`]).
    pub fn parse(text: &str) -> Result<Self, KeyFileError> {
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
        file.check()?;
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
                check_specs(
                    &format!("types.{doc_type}.files.\"{pattern}\".keys"),
                    &file.keys,
                    Scope::File,
                )?;
            }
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
    let in_file = FILE_SERVER_OWNED.contains(&name) || matches!(name, "tags" | "aliases");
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
            "file pattern \"{pattern}\" must be a path inside the document's folder, without .md"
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
                    merge_specs(specs, &file_spec.keys, *layer);
                }
            }
        }
        list.check()?;
        Ok(list)
    }

    fn check(&self) -> Result<(), KeyFileError> {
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
                    value: spec.value,
                    values: spec.values.clone().unwrap_or_default(),
                    aliases,
                    layer: layer.unwrap_or(Layer::BuiltIn),
                },
            );
        }
        rules
    }

    /// The keys allowed in the main file of a document of `doc_type`
    /// (`file` `None`), or in its sub-file at `file` (its path inside the
    /// folder, without `.md`).
    #[must_use]
    pub fn rules_for(&self, doc_type: &str, file: Option<&str>) -> Rules {
        let merged = self.types.get(doc_type);
        let scoped = match file {
            None => merged.map(|t| &t.keys),
            Some(path) => merged.and_then(|t| {
                t.files
                    .iter()
                    .find(|(pattern, _)| pattern_matches(pattern, path))
                    .map(|(_, specs)| specs)
            }),
        };
        Self::rules_from(&self.common, scoped)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> KeyFile {
        KeyFile::parse(text).unwrap()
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
}
