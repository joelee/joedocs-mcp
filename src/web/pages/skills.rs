//! The Skills page (JD-156 REQ-05): the skills this server serves over MCP,
//! from the same snapshot, and each skill's own page with its text. Both
//! only read: they have no form, and write nothing.

use std::rc::Rc;
use std::sync::Arc;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::markdown::{self, ApprovalRecord, CommentState, QuickDocument, Resolver, Target};
use super::super::on_this_page::{Listed, listed};
use super::super::plantuml::Diagrams;
use super::super::{Session, WebError, WebState, render};
use super::document::{PropValue, Property, highlight_src, property, with_pele_policy};
use super::{Chrome, Section};
use crate::document::front_matter;
use crate::document::headings::Headings;
use crate::document::keys::KeyList;
use crate::skills::{Entry, Kind, Origin, is_built_in};
use crate::store::LinkFiles;

/// Resolves nothing: a skill's text never looks up or names a document
/// (JD-156 D-17).
struct NoDocuments;

impl Resolver for NoDocuments {
    fn wiki(&self, _: &str) -> Option<Target> {
        None
    }

    fn document(&self, _: &str) -> bool {
        false
    }

    fn quick_document(&self, _: &str) -> QuickDocument {
        QuickDocument::Missing
    }

    fn comment(&self, _: &str, _: u64) -> CommentState {
        CommentState::Missing
    }

    fn approval(&self, _: &str, _: u64) -> Option<ApprovalRecord> {
        None
    }

    fn files(&self, _: &str, _: Option<u64>) -> LinkFiles {
        LinkFiles::default()
    }

    fn key_list(&self, _: &str) -> Option<Arc<KeyList>> {
        None
    }

    fn headings(&self, _: &str, _: Option<&str>) -> Rc<Headings> {
        Rc::default()
    }
}

/// Where a served skill comes from, as the pages say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    BuiltIn,
    /// The server's skills folder has a skill of a built-in one's name.
    Overrides,
    /// The server's skills folder adds it.
    Added,
}

impl Source {
    fn of(entry: &Entry) -> Self {
        match entry.origin {
            Origin::BuiltIn => Self::BuiltIn,
            Origin::Override if is_built_in(&entry.name) => Self::Overrides,
            Origin::Override => Self::Added,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::Overrides => "overrides the built-in",
            Self::Added => "added",
        }
    }
}

/// A served skill, as a row and as a page show it.
struct Skill<'a> {
    entry: &'a Entry,
    source: Source,
    /// The release of a built-in skill; one from the skills folder has no
    /// version of its own (D-15).
    version: &'static str,
}

impl<'a> Skill<'a> {
    fn of(state: &'a WebState, entry: &'a Entry) -> Self {
        let source = Source::of(entry);
        Self {
            entry,
            source,
            version: if source == Source::BuiltIn {
                state.skills.release()
            } else {
                "from the server's skills folder"
            },
        }
    }

    /// The name of its one file.
    fn file(&self) -> &'static str {
        match self.entry.kind {
            Kind::Skill => "SKILL.md",
            Kind::AgentsMd => "joedocs-AGENTS.md",
        }
    }
}

#[derive(Template)]
#[template(path = "skills.html")]
struct SkillsPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    skills: Vec<Skill<'a>>,
}

#[derive(Template)]
#[template(path = "skill.html")]
struct SkillPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    skill: Skill<'a>,
    /// The file's place on disk, for a global admin, when it is not built
    /// in.
    path: Option<String>,
    /// Its front matter but the name and description, which the page's
    /// head shows.
    properties: Vec<Property>,
    rendered: String,
    headings: Vec<Listed>,
    needs_pele: bool,
    highlight: Option<&'static str>,
    text_width: u32,
}

/// `GET /admin/skills`.
pub(crate) fn list(state: &WebState, session: &Session) -> Response {
    let skills = state.skills.entries().iter();
    render(
        StatusCode::OK,
        &SkillsPage {
            title: "Skills",
            assets: assets::urls(&session.look),
            chrome: Chrome::new(session, Section::Skills, ""),
            skills: skills.map(|entry| Skill::of(state, entry)).collect(),
        },
    )
}

/// `GET /admin/skills/{name}`.
pub(crate) fn skill(state: &WebState, session: &Session, name: &str) -> Result<Response, WebError> {
    let entry = state.skills.get(name).ok_or_else(|| {
        WebError::new(StatusCode::NOT_FOUND, "not_found", "no such skill").with_link(
            "Not found",
            (Section::Skills.href(), "All skills"),
            None,
        )
    })?;
    let skill = Skill::of(state, entry);
    let path = (session.roles.is_global_admin() && skill.source != Source::BuiltIn).then(|| {
        let folder = &state.options.skill_settings.dir;
        folder
            .join(&entry.name)
            .join(skill.file())
            .display()
            .to_string()
    });
    // Every key but the two in the page's head: tags and aliases too, which
    // nothing else on this page shows (JD-157 LOW-02).
    let properties = front_matter::parse(&entry.content)
        .map(|parsed| parsed.fields)
        .unwrap_or_default()
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "name" | "description"))
        .map(|(key, value)| property(key, value, &NoDocuments))
        .collect();
    // PlantUML stays as source: drawing it saves files, or asks another
    // server, and this page does neither.
    let mut rendered = markdown::render_with(&entry.content, &NoDocuments, &Diagrams::Source);
    rendered.needs_highlight &= state.options.code_highlighting;
    let page = SkillPage {
        title: &entry.name,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Skills, ""),
        path,
        properties,
        needs_pele: rendered.needs_pele,
        highlight: highlight_src(&rendered),
        headings: listed(rendered.headings, state.options.toc_depth),
        rendered: rendered.html,
        text_width: state.options.text_width,
        skill,
    };
    let response = render(StatusCode::OK, &page);
    Ok(if page.needs_pele {
        with_pele_policy(response, state)
    } else {
        response
    })
}
