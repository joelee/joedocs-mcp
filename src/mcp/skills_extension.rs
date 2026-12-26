//! The MCP Skills extension (SEP-2640, `io.modelcontextprotocol/skills`),
//! labelled beta: `skills/list`, `skills/get` and `resources/read` of
//! `skill://<name>/SKILL.md`, served from the skills catalogue (JD-153
//! REQ-06). It follows the beta specification at
//! `modelcontextprotocol/ext-skills` commit
//! `1556add740cef9fb4322ee084f6ecaa4574fdece`, and is outside the stable
//! interfaces. `joedocs-agents` is not a skill, so it is never offered here:
//! `get_skill` serves it.

use rmcp::ErrorData;
use rmcp::model::{
    CacheScope, GetSkillResult, ListResourcesResult, ListSkillsResult, ReadResourceResult,
    Resource, ResourceContents, ServerCapabilities, Skill, SkillFrontmatter, SkillResource,
    SkillResources,
};

use crate::document::front_matter;
use crate::skills::{Catalogue, Entry};

/// How long a client may cache a reply: five minutes, the trial's value.
const TTL_MS: u64 = 300_000;

const MARKDOWN: &str = "text/markdown";

/// The server's capabilities without Events: tools always, and the
/// extension with the resources it rides on when `extension` is on.
#[must_use]
pub fn capabilities(extension: bool) -> ServerCapabilities {
    if extension {
        ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_skills()
            .build()
    } else {
        ServerCapabilities::builder().enable_tools().build()
    }
}

/// `skill://<name>/SKILL.md`.
fn uri(name: &str) -> String {
    format!("skill://{name}/SKILL.md")
}

/// The skill (never `joedocs-agents`) served at `uri`.
fn find<'c>(catalogue: &'c Catalogue, uri: &str) -> Option<&'c Entry> {
    let name = uri.strip_prefix("skill://")?.strip_suffix("/SKILL.md")?;
    catalogue.skills().find(|entry| entry.name == name)
}

/// The skill's entry: its front matter as written (the name and
/// description as the catalogue read them), and its one file.
fn skill(entry: &Entry) -> Skill {
    let mut frontmatter = SkillFrontmatter::new(&entry.name, &entry.description);
    if let Ok(parsed) = front_matter::parse(&entry.content) {
        for (key, value) in parsed.fields {
            if key != "name" && key != "description" {
                frontmatter = frontmatter.with_field(key, value);
            }
        }
    }
    let uri = uri(&entry.name);
    let file = SkillResource::new(&uri, &entry.digest, entry.size);
    Skill::new(uri, frontmatter, SkillResources::Files(vec![file]))
}

/// `skills/list`: every skill, on one page.
#[must_use]
pub fn list(catalogue: &Catalogue) -> ListSkillsResult {
    let mut result = ListSkillsResult::with_all_items(catalogue.skills().map(skill).collect());
    result.ttl_ms = Some(TTL_MS);
    result.cache_scope = Some(CacheScope::Public);
    result
}

/// `skills/get`.
///
/// # Errors
///
/// Invalid params (`-32602`) when no skill is served at `uri`.
pub fn get(catalogue: &Catalogue, uri: &str) -> Result<GetSkillResult, ErrorData> {
    let entry = find(catalogue, uri)
        .ok_or_else(|| ErrorData::invalid_params(format!("unknown skill {uri}"), None))?;
    Ok(GetSkillResult::new(skill(entry))
        .with_ttl_ms(TTL_MS)
        .with_cache_scope(CacheScope::Public))
}

/// `resources/list`: each skill's `SKILL.md`.
#[must_use]
pub fn resources(catalogue: &Catalogue) -> ListResourcesResult {
    let mut result = ListResourcesResult::with_all_items(
        catalogue
            .skills()
            .map(|entry| {
                Resource::new(uri(&entry.name), &entry.name)
                    .with_description(&entry.description)
                    .with_mime_type(MARKDOWN)
                    .with_size(entry.size)
            })
            .collect(),
    );
    result.ttl_ms = Some(TTL_MS);
    result.cache_scope = Some(CacheScope::Public);
    result
}

/// `resources/read` of a skill's `SKILL.md`: its exact text.
///
/// # Errors
///
/// Resource not found when no skill is served at `uri`.
pub fn read(catalogue: &Catalogue, uri: &str) -> Result<ReadResourceResult, ErrorData> {
    let entry = find(catalogue, uri)
        .ok_or_else(|| ErrorData::resource_not_found(format!("no resource {uri}"), None))?;
    let contents = ResourceContents::text(entry.content.to_string(), uri).with_mime_type(MARKDOWN);
    Ok(ReadResourceResult::new(vec![contents])
        .with_ttl_ms(TTL_MS)
        .with_cache_scope(CacheScope::Public))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_skill_uris_of_served_skills_resolve() {
        let catalogue = Catalogue::built_in().unwrap();
        assert!(find(&catalogue, "skill://joedocs-planner/SKILL.md").is_some());
        assert!(find(&catalogue, "skill://joedocs-agents/SKILL.md").is_none());
        assert!(find(&catalogue, "skill://joedocs-planner/other.md").is_none());
        assert!(find(&catalogue, "file://joedocs-planner/SKILL.md").is_none());
        assert!(get(&catalogue, "skill://nope/SKILL.md").is_err());
        assert!(read(&catalogue, "skill://nope/SKILL.md").is_err());
    }

    #[test]
    fn the_capabilities_follow_the_setting() {
        let on = serde_json::to_value(capabilities(true)).unwrap();
        assert!(
            on["extensions"]["io.modelcontextprotocol/skills"].is_object(),
            "{on}"
        );
        assert!(on["resources"].is_object(), "{on}");
        let off = serde_json::to_value(capabilities(false)).unwrap();
        assert_eq!(off, serde_json::json!({"tools": {}}));
    }
}
