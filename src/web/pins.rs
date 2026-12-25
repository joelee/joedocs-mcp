//! The projects a user pinned to the side menu (JD-159 REQ-01, REQ-02).
//!
//! They are kept in the browser, in a cookie of their own (D-09), so the
//! server draws the menu whole and the store holds nothing. The cookie
//! names the user it belongs to, the day it was last written and the
//! projects' row IDs in the order pinned, never a name:
//! `<user>.<yyyy-mm-dd>.<id>.<id>`. It gives no right to anything: each
//! project in it is checked against what the person may see now.
//!
//! It outlives sessions (D-22): signing out and the pages without a session
//! leave it, browsers keep a cookie at most 400 days, and the first page
//! opened on a new day renews it. A page opened by another user deletes it.

use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use secrecy::ExposeSecret as _;

use super::pages::view::SessionView;
use super::session;
use crate::store::{self, ProjectRow, Store};

/// The cookie name over HTTPS.
const SECURE_COOKIE: &str = "__Host-joedocs_pins";
/// The cookie name over loopback HTTP.
const PLAIN_COOKIE: &str = "joedocs_pins";
/// 400 days, the longest a browser keeps a cookie.
const MAX_AGE: u32 = 400 * 24 * 60 * 60;
/// The most projects read from a cookie. More than can be pinned, as the
/// pins of projects now hidden from the person stay in it.
const MOST_READ: usize = 32;
/// The longest cookie value read.
const LONGEST_VALUE: usize = 1024;

/// A user's pinned projects, as their browser's cookie names them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Pins {
    /// The most the user may pin; 0 while pinning is off, and for an admin
    /// token's session.
    limit: usize,
    /// The pinned projects that exist, in the order pinned, those hidden
    /// from the person included.
    projects: Vec<ProjectRow>,
    /// Whose cookie it is, and when it was written, when it is this
    /// user's.
    written: Option<(String, String)>,
    /// Whether the browser holds another user's cookie.
    foreign: bool,
}

/// A pin refused because the most are pinned: their titles, and the most.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{} pinned, and {limit} is the most: unpin one first", are(.titles))]
pub(crate) struct Full {
    titles: Vec<String>,
    limit: usize,
}

/// `A is`, `A and B are`, `A, B and C are`.
fn are(titles: &[String]) -> String {
    match titles {
        [] => "None is".to_owned(),
        [one] => format!("{one} is"),
        [first @ .., last] => format!("{} and {last} are", first.join(", ")),
    }
}

/// What a well-formed cookie says.
#[derive(Debug, PartialEq, Eq)]
struct Value<'a> {
    user: &'a str,
    day: &'a str,
    ids: Vec<i64>,
}

/// Reads a cookie's `value`; `None` when any of it makes no sense.
fn parse(value: &str) -> Option<Value<'_>> {
    if value.len() > LONGEST_VALUE {
        return None;
    }
    let mut parts = value.split('.');
    let user = parts.next().filter(|u| {
        !u.is_empty()
            && u.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })?;
    let day = parts.next().filter(|d| {
        d.len() == 10
            && d.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
    })?;
    let mut ids = Vec::new();
    for part in parts {
        let id = part.parse::<i64>().ok().filter(|id| *id > 0)?;
        if !ids.contains(&id) && ids.len() < MOST_READ {
            ids.push(id);
        }
    }
    Some(Value { user, day, ids })
}

/// The day of a store timestamp (`2026-12-25T00:00:00Z`).
fn day_of(now: &str) -> &str {
    now.get(..10).unwrap_or(now)
}

impl Pins {
    /// The pins of the user `user_id` in the request's cookie, at most
    /// `limit` of them drawn.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub(crate) fn of_user(
        store: &Store,
        headers: &HeaderMap,
        user_id: &str,
        limit: usize,
    ) -> Result<Self, store::Error> {
        let mut pins = Self {
            limit,
            ..Self::default()
        };
        let cookie = session::named_cookie(headers, SECURE_COOKIE, PLAIN_COOKIE);
        let Some(value) = cookie.as_ref().and_then(|c| parse(c.expose_secret())) else {
            return Ok(pins);
        };
        if value.user != user_id {
            pins.foreign = true;
            return Ok(pins);
        }
        for id in value.ids {
            pins.projects.extend(store.project_by_id(id)?);
        }
        pins.written = Some((value.user.to_owned(), value.day.to_owned()));
        Ok(pins)
    }

    /// Whether the user may pin projects at all.
    pub(crate) fn on(&self) -> bool {
        self.limit > 0
    }

    /// Whether the project with row ID `id` is pinned.
    pub(crate) fn has(&self, id: i64) -> bool {
        self.projects.iter().any(|p| p.id == id)
    }

    /// The pins the menu draws: those the session views, at most the
    /// limit, in the order pinned.
    pub(crate) fn drawn<'a>(
        &'a self,
        view: &'a SessionView,
    ) -> impl Iterator<Item = &'a ProjectRow> {
        self.projects
            .iter()
            .filter(|p| view.covers(&p.name))
            .take(self.limit)
    }

    /// These pins and `project`, last.
    ///
    /// # Errors
    ///
    /// [`Full`] when the pins the person may see, whatever the active set,
    /// are the most already (D-10).
    pub(crate) fn with(&self, project: &ProjectRow, view: &SessionView) -> Result<Self, Full> {
        let mut pins = self.clone();
        if self.has(project.id) {
            return Ok(pins);
        }
        let titles: Vec<String> = self
            .projects
            .iter()
            .filter(|p| view.sees(&p.name))
            .map(|p| p.title.clone())
            .collect();
        if titles.len() >= self.limit {
            return Err(Full {
                titles,
                limit: self.limit,
            });
        }
        // Room in the cookie: the oldest pin the person cannot see goes.
        if pins.projects.len() >= MOST_READ
            && let Some(hidden) = pins.projects.iter().position(|p| !view.sees(&p.name))
        {
            pins.projects.remove(hidden);
        }
        pins.projects.push(project.clone());
        Ok(pins)
    }

    /// These pins without the project with row ID `id`.
    pub(crate) fn without(&self, id: i64) -> Self {
        let mut pins = self.clone();
        pins.projects.retain(|p| p.id != id);
        pins
    }

    /// `reply`, storing these pins as `user_id`'s, written at `now`; with
    /// no pin left, deleting the cookie.
    pub(crate) fn written(
        &self,
        mut reply: Response,
        headers: &HeaderMap,
        user_id: &str,
        now: &str,
    ) -> Response {
        if self.projects.is_empty() {
            return deleted(reply);
        }
        let (name, secure) = if session::over_https(headers) {
            (SECURE_COOKIE, "; Secure")
        } else {
            (PLAIN_COOKIE, "")
        };
        let mut value = format!("{user_id}.{}", day_of(now));
        for project in &self.projects {
            value.push('.');
            value.push_str(&project.id.to_string());
        }
        let cookie =
            format!("{name}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={MAX_AGE}{secure}");
        if let Ok(cookie) = HeaderValue::from_str(&cookie) {
            reply.headers_mut().append(header::SET_COOKIE, cookie);
        }
        reply
    }

    /// `page`, which a person opened at `now`: it deletes another user's
    /// cookie, and renews this user's on the first page of a day.
    pub(crate) fn kept_up(&self, page: Response, headers: &HeaderMap, now: &str) -> Response {
        if self.foreign {
            return deleted(page);
        }
        match &self.written {
            Some((user, day)) if day != day_of(now) => self.written(page, headers, user, now),
            _ => page,
        }
    }
}

/// `reply`, deleting the cookie under both its names.
fn deleted(mut reply: Response) -> Response {
    for clear in [
        "__Host-joedocs_pins=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0; Secure",
        "joedocs_pins=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0",
    ] {
        reply
            .headers_mut()
            .append(header::SET_COOKIE, HeaderValue::from_static(clear));
    }
    reply
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn project(id: i64) -> ProjectRow {
        ProjectRow {
            id,
            name: format!("p{id}"),
            key: format!("P{id}"),
            title: format!("Project {id}"),
            created_at: "t".into(),
            documents: 0,
            owner_id: None,
        }
    }

    fn pins(limit: usize, ids: impl IntoIterator<Item = i64>) -> Pins {
        Pins {
            limit,
            projects: ids.into_iter().map(project).collect(),
            ..Pins::default()
        }
    }

    fn ids(pins: &Pins) -> Vec<i64> {
        pins.projects.iter().map(|p| p.id).collect()
    }

    fn cookies(reply: &Response) -> Vec<&str> {
        reply
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect()
    }

    #[test]
    fn a_cookie_is_read_whole_or_not_at_all() {
        assert_eq!(
            parse("u1.2026-12-25.3.1.3"),
            Some(Value {
                user: "u1",
                day: "2026-12-25",
                ids: vec![3, 1]
            })
        );
        for bad in [
            "",
            "u1",
            "u1.today.1",
            "u1.2026-12-25.x",
            "u1.2026-12-25.-1",
            "u1.2026-12-25.",
            ".2026-12-25.1",
            "u 1.2026-12-25.1",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        let ids: Vec<String> = (1..100).map(|n| n.to_string()).collect();
        let many = format!(".{}", ids.join("."));
        let long = format!("u1.2026-12-25{many}");
        assert_eq!(parse(&long).unwrap().ids.len(), MOST_READ);
        assert_eq!(parse(&format!("u1.2026-12-25{}", many.repeat(9))), None);
    }

    #[test]
    fn the_limit_counts_what_the_person_sees_and_hidden_pins_make_room() {
        let visible: BTreeSet<String> = ["p1", "p2", "p90"].map(str::to_owned).into();
        let view = SessionView::within(store::ProjectSets::default(), Some(visible));
        let one = pins(2, [7, 1]);
        assert_eq!(ids(&one.with(&project(2), &view).unwrap()), [7, 1, 2]);
        let full = pins(2, [1, 7, 2]).with(&project(90), &view).unwrap_err();
        assert_eq!(
            full.to_string(),
            "Project 1 and Project 2 are pinned, and 2 is the most: unpin one first"
        );
        let crowded = pins(2, std::iter::once(1).chain(10..41));
        let kept = ids(&crowded.with(&project(2), &view).unwrap());
        assert_eq!(kept.len(), MOST_READ);
        assert_eq!((kept[0], kept[1], kept[31]), (1, 11, 2));
    }

    #[test]
    fn a_lower_limit_draws_the_first_pins() {
        let all = SessionView::all();
        let many = pins(2, [3, 1, 2]);
        let drawn: Vec<i64> = many.drawn(&all).map(|p| p.id).collect();
        assert_eq!(drawn, [3, 1]);
        assert!(many.has(2));
        assert_eq!(pins(0, [3]).drawn(&all).count(), 0);
        assert!(
            pins(1, [3])
                .with(&project(1), &all)
                .unwrap_err()
                .to_string()
                .starts_with("Project 3 is pinned, and 1 is the most")
        );
    }

    #[test]
    fn over_https_the_cookie_has_its_https_name() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("__Host-joedocs_session=jdu_x"),
        );
        let reply =
            pins(3, [4, 2]).written(Response::default(), &headers, "u1", "2026-12-25T01:02:03Z");
        assert_eq!(
            cookies(&reply),
            [
                "__Host-joedocs_pins=u1.2026-12-25.4.2; HttpOnly; SameSite=Strict; Path=/; Max-Age=34560000; Secure"
            ]
        );
        let reply = pins(3, []).written(Response::default(), &headers, "u1", "2026-12-25T");
        assert_eq!(cookies(&reply).len(), 2);
    }
}
