//! Rules a typed configuration must satisfy beyond its types.

use std::collections::BTreeSet;
use std::path::Path;

use super::Config;
use crate::document::is_slug;

/// One broken rule, naming the dotted key at fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// Dotted key, e.g. `documents.default_type`.
    pub key: &'static str,
    /// What is wrong with its value.
    pub message: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.key, self.message)
    }
}

impl Violation {
    fn new(key: &'static str, message: impl Into<String>) -> Self {
        Self {
            key,
            message: message.into(),
        }
    }
}

impl Config {
    /// Problems that do not stop the server: the setting falls back to
    /// something usable, and `joedocs check` and `joedocs status` report
    /// them. Only `documents.closed_statuses` and the deprecated
    /// `documents.index_file` and `admin.session_hours` have any (the
    /// exceptions to "a bad value is a start-up error", recorded in
    /// `AGENTS.md`).
    #[must_use]
    pub fn warnings(&self) -> Vec<Violation> {
        let mut warnings = self.closed_statuses_warnings();
        if self.documents.index_file_set {
            warnings.push(Violation::new(
                "documents.index_file",
                "is no longer used and is ignored: INDEX.md is no longer maintained (the key is removed in 1.0)",
            ));
        }
        if self.admin.session_hours_set {
            warnings.push(Violation::new(
                "admin.session_hours",
                "is no longer used and is ignored: sessions follow admin.auth_session_lifetime_expiry and admin.auth_session_idle_expiry (the key is removed in 1.0)",
            ));
        }
        warnings
    }

    /// The warnings for `documents.closed_statuses`.
    fn closed_statuses_warnings(&self) -> Vec<Violation> {
        let docs = &self.documents;
        let key = "documents.closed_statuses";
        if docs.closed_statuses.is_empty() {
            return vec![Violation::new(
                key,
                format!(
                    "is empty; the default is used: {}",
                    super::DEFAULT_CLOSED_STATUSES.join(", ")
                ),
            )];
        }
        // Names from the default that a server does not list are dropped
        // quietly: the operator did not choose them.
        if docs.closed_statuses == super::DEFAULT_CLOSED_STATUSES {
            return Vec::new();
        }
        docs.closed_statuses
            .iter()
            .filter(|name| !docs.statuses.contains(name))
            .map(|name| {
                Violation::new(
                    key,
                    format!("\"{name}\" is not one of documents.statuses, so it is ignored"),
                )
            })
            .collect()
    }

    /// Checks the rules that types alone cannot express. The first broken
    /// rule is returned.
    ///
    /// # Errors
    ///
    /// Returns the [`Violation`] for the first key that breaks a rule.
    pub fn validate(&self) -> Result<(), Violation> {
        if self.server.allowed_hosts.is_empty() {
            return Err(Violation::new(
                "server.allowed_hosts",
                "must not be empty; list the host names clients use, such as localhost",
            ));
        }
        for host in &self.server.allowed_hosts {
            if host.is_empty() || host.contains(['/', ' ', '?', '#', '@']) {
                return Err(Violation::new(
                    "server.allowed_hosts",
                    format!(
                        "\"{host}\" is not a host name like docs.example.net or localhost:8750"
                    ),
                ));
            }
        }
        for origin in &self.server.allowed_origins {
            if !is_origin(origin) {
                return Err(Violation::new(
                    "server.allowed_origins",
                    format!("\"{origin}\" is not an origin like https://docs.example.net"),
                ));
            }
        }
        self.validate_admin_and_client()?;
        if self.documents.max_files == 0 {
            return Err(Violation::new(
                "documents.max_files",
                "must be greater than 0",
            ));
        }
        if self.server.max_document_bytes == 0 {
            return Err(Violation::new(
                "server.max_document_bytes",
                "must be greater than 0",
            ));
        }
        absolute_or_empty("storage.home", &self.storage.home)?;
        absolute_or_empty("storage.state_dir", &self.storage.state_dir)?;
        absolute_or_empty("admin.web_themes_dir", &self.admin.web_themes_dir)?;
        absolute_or_empty("skills.dir", &self.skills.dir)?;

        let docs = &self.documents;
        slug_list("documents.types", &docs.types)?;
        if docs.types.iter().any(|t| t == "all") {
            return Err(Violation::new(
                "documents.types",
                "\"all\" is reserved for listing every type",
            ));
        }
        slug_list("documents.statuses", &docs.statuses)?;
        member(
            "documents.default_type",
            &docs.default_type,
            "documents.types",
            &docs.types,
        )?;
        member(
            "documents.default_status",
            &docs.default_status,
            "documents.statuses",
            &docs.statuses,
        )?;
        active_statuses(docs)?;
        editable_types(docs)?;
        self.validate_status_workflow()
    }

    /// `[status_workflow]` (JD-128 D-09): its types must be document types
    /// whether it is on or off; while it is on, every status it names must
    /// be in `documents.statuses`, and `initial` must not be empty. While
    /// off, a server with its own statuses can leave the defaults alone.
    fn validate_status_workflow(&self) -> Result<(), Violation> {
        let workflow = self
            .status_workflow
            .without_unused_defaults(&self.documents.statuses, &self.documents.types);
        if let Some(doc_type) = workflow
            .types
            .keys()
            .find(|t| !self.documents.types.contains(t))
        {
            return Err(Violation::new(
                "status_workflow.types",
                format!("\"{doc_type}\" is not one of documents.types"),
            ));
        }
        if !workflow.enabled {
            return Ok(());
        }
        if workflow.initial.is_empty() {
            return Err(Violation::new(
                "status_workflow.initial",
                "must not be empty",
            ));
        }
        match workflow
            .named_statuses()
            .into_iter()
            .find(|(_, _, status)| !self.documents.statuses.iter().any(|s| s == status))
        {
            Some((key, path, status)) => Err(Violation::new(
                key,
                format!("\"{status}\" (in {path}) is not one of documents.statuses"),
            )),
            None => Ok(()),
        }
    }

    /// The rules for `[admin]` and `[client]`.
    fn validate_admin_and_client(&self) -> Result<(), Violation> {
        if !self.client.server.is_empty() && !is_server_url(&self.client.server) {
            return Err(Violation::new(
                "client.server",
                format!(
                    "\"{}\" must be an https:// URL like https://docs.example.net (or http:// to localhost, 127.0.0.1 or [::1])",
                    self.client.server
                ),
            ));
        }
        if !(1..=8760).contains(&self.admin.auth_session_lifetime_expiry) {
            return Err(Violation::new(
                "admin.auth_session_lifetime_expiry",
                "must be from 1 to 8760 hours (a year)",
            ));
        }
        if !(1..=8760).contains(&self.admin.auth_session_idle_expiry) {
            return Err(Violation::new(
                "admin.auth_session_idle_expiry",
                "must be from 1 to 8760 hours (a year)",
            ));
        }
        if self.admin.auth_session_idle_expiry > self.admin.auth_session_lifetime_expiry {
            return Err(Violation::new(
                "admin.auth_session_idle_expiry",
                format!(
                    "must not be above admin.auth_session_lifetime_expiry ({} hours)",
                    self.admin.auth_session_lifetime_expiry
                ),
            ));
        }
        if !(1..=365).contains(&self.admin.device_days) {
            return Err(Violation::new(
                "admin.device_days",
                "must be from 1 to 365 (a year)",
            ));
        }
        if !(500..=10_000).contains(&self.admin.board_refresh_ms) {
            return Err(Violation::new(
                "admin.board_refresh_ms",
                "must be from 500 to 10000 (milliseconds)",
            ));
        }
        if self.admin.board_preview_ms > 10_000 {
            return Err(Violation::new(
                "admin.board_preview_ms",
                "must be from 0 to 10000 (milliseconds; 0 turns hover previews off)",
            ));
        }
        let width = self.admin.web_text_width;
        if width != 0 && !(40..=400).contains(&width) {
            return Err(Violation::new(
                "admin.web_text_width",
                "must be from 40 to 400 (characters), or 0 for no cap",
            ));
        }
        if !(1..=6).contains(&self.admin.web_toc_depth) {
            return Err(Violation::new(
                "admin.web_toc_depth",
                "must be from 1 to 6 (heading levels)",
            ));
        }
        if self.admin.web_pinned_projects > 10 {
            return Err(Violation::new(
                "admin.web_pinned_projects",
                "must be from 0 to 10 (projects; 0 turns pinning off)",
            ));
        }
        if !self.client.user.is_empty() && !crate::document::is_slug(&self.client.user) {
            return Err(Violation::new(
                "client.user",
                format!(
                    "\"{}\" must be a user name: lower-case letters, digits and '-', starting with a letter or digit",
                    self.client.user
                ),
            ));
        }
        if self.admin.web_ui && !self.admin.enabled {
            return Err(Violation::new(
                "admin.web_ui",
                "needs admin.enabled = true: the web interface is part of the admin API",
            ));
        }
        if !self.admin.web_plantuml_url.is_empty() && !is_service_url(&self.admin.web_plantuml_url)
        {
            return Err(Violation::new(
                "admin.web_plantuml_url",
                format!(
                    "\"{}\" must be an https:// URL like https://www.plantuml.com/plantuml (or http:// to localhost, 127.0.0.1 or [::1]), with no query or fragment",
                    self.admin.web_plantuml_url
                ),
            ));
        }
        Ok(())
    }
}

/// `documents.active_statuses` (JD-128 D-17): not empty, and every name in
/// `documents.statuses`, except the default's, which a server with its own
/// statuses may not list ([`super::DocumentsConfig::active_statuses`] drops
/// them).
fn active_statuses(docs: &super::DocumentsConfig) -> Result<(), Violation> {
    let key = "documents.active_statuses";
    if docs.active_statuses.is_empty() {
        return Err(Violation::new(key, "must not be empty"));
    }
    if docs.active_statuses == super::DEFAULT_ACTIVE_STATUSES {
        return Ok(());
    }
    match docs
        .active_statuses
        .iter()
        .find(|name| !docs.statuses.contains(name))
    {
        Some(name) => Err(Violation::new(
            key,
            format!("\"{name}\" is not one of documents.statuses"),
        )),
        None => Ok(()),
    }
}

/// `documents.editable_types` (JD-141 D-02): every name must be in
/// `documents.types`, except the default's, which a server with its own
/// types may not list ([`super::DocumentsConfig::editable_types`] drops
/// them). An empty list makes no type editable.
fn editable_types(docs: &super::DocumentsConfig) -> Result<(), Violation> {
    // Only the built-in default may name types a server does not list; a
    // value set in a file or an override is checked even when it equals
    // the default (JD-147 LOW-01).
    if !docs.editable_types_set && docs.editable_types == super::DEFAULT_EDITABLE_TYPES {
        return Ok(());
    }
    match docs
        .editable_types
        .iter()
        .find(|name| !docs.types.contains(name))
    {
        Some(name) => Err(Violation::new(
            "documents.editable_types",
            format!("\"{name}\" is not one of documents.types"),
        )),
        None => Ok(()),
    }
}

/// `scheme://host[:port]` with an http(s) scheme and no path.
fn is_origin(value: &str) -> bool {
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    rest.is_some_and(|host| !host.is_empty() && !host.contains(['/', '?', '#', ' ']))
}

fn absolute_or_empty(key: &'static str, path: &Path) -> Result<(), Violation> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        Ok(())
    } else {
        Err(Violation::new(
            key,
            format!("\"{}\" must be an absolute path", path.display()),
        ))
    }
}

fn slug_list(key: &'static str, values: &[String]) -> Result<(), Violation> {
    if values.is_empty() {
        return Err(Violation::new(key, "must not be empty"));
    }
    let mut seen = BTreeSet::new();
    for value in values {
        if !is_slug(value) {
            return Err(Violation::new(
                key,
                format!(
                    "\"{value}\" must be lower-case letters, digits and '-', starting with a letter or digit"
                ),
            ));
        }
        if !seen.insert(value) {
            return Err(Violation::new(key, format!("\"{value}\" is listed twice")));
        }
    }
    Ok(())
}

fn member(
    key: &'static str,
    value: &str,
    list_key: &str,
    list: &[String],
) -> Result<(), Violation> {
    if list.iter().any(|item| item == value) {
        Ok(())
    } else {
        Err(Violation::new(
            key,
            format!("\"{value}\" is not one of {list_key}"),
        ))
    }
}

/// `https://host[:port][/]`, or `http://` to a loopback host.
/// Whether `url` is a usable `client.server`: `https://host[:port]`, or
/// `http://` to `localhost`, `127.0.0.1` or `[::1]`, with no path.
pub(crate) fn is_server_url(url: &str) -> bool {
    let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        return false;
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() || authority.contains(['/', '?', '#', '@', ' ']) {
        return false;
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, after)) = bracketed.split_once(']') else {
            return false;
        };
        if !(after.is_empty() || after.strip_prefix(':').is_some_and(is_port)) {
            return false;
        }
        host
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if is_port(port) => host,
            Some(_) => return false,
            None => authority,
        }
    };
    !host.is_empty() && (secure || matches!(host, "localhost" | "127.0.0.1" | "::1"))
}

/// Whether `url` is a usable service base URL: what [`is_server_url`]
/// accepts, optionally followed by a path, with no query or fragment.
fn is_service_url(url: &str) -> bool {
    let Some(scheme_end) = url.find("://") else {
        return false;
    };
    let after = scheme_end + 3;
    let (base, path) = match url[after..].find('/') {
        Some(slash) => url.split_at(after + slash),
        None => (url, ""),
    };
    is_server_url(base) && !path.contains(['?', '#', ' ', '@'])
}

fn is_port(port: &str) -> bool {
    !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn violation(edit: impl FnOnce(&mut Config)) -> Violation {
        let mut config = Config::default();
        edit(&mut config);
        config.validate().unwrap_err()
    }

    #[test]
    fn origins_must_be_scheme_and_host_only() {
        let mut config = Config::default();
        config.server.allowed_origins = vec![
            "https://docs.example.net".into(),
            "http://localhost:8750".into(),
        ];
        assert_eq!(config.validate(), Ok(()));

        for bad in [
            "docs.example.net",
            "https://",
            "https://a/b",
            "ftp://a",
            "https://a b",
        ] {
            let v = violation(|c| c.server.allowed_origins = vec![bad.into()]);
            assert_eq!(v.key, "server.allowed_origins", "{bad}");
        }
    }

    #[test]
    fn allowed_hosts_must_be_bare_host_names() {
        let v = violation(|c| c.server.allowed_hosts.clear());
        assert_eq!(v.key, "server.allowed_hosts");
        assert!(v.message.contains("must not be empty"), "{}", v.message);
        for bad in ["", "https://x", "x/y", "a b"] {
            let v = violation(|c| c.server.allowed_hosts = vec![bad.into()]);
            assert_eq!(v.key, "server.allowed_hosts", "{bad}");
        }
        let mut config = Config::default();
        config.server.allowed_hosts = vec!["docs.example.net".into(), "localhost:8750".into()];
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn client_servers_are_https_or_loopback_http() {
        for good in [
            "https://docs.example.net",
            "https://docs.example.net/",
            "https://docs.example.net:8443",
            "http://localhost:8750",
            "http://127.0.0.1:8750",
            "http://[::1]:8750",
            "https://[2001:db8::1]",
        ] {
            assert!(is_server_url(good), "{good}");
        }
        for bad in [
            "http://example.com",
            "https://",
            "https://host/path",
            "https://user@host",
            "ftp://host",
            "https://host:port",
            "http://[::1",
            "docs.example.net",
        ] {
            assert!(!is_server_url(bad), "{bad}");
        }
        let v = violation(|c| c.client.server = "http://example.com".into());
        assert_eq!(v.key, "client.server");
    }

    #[test]
    fn the_web_interface_needs_the_admin_api() {
        let v = violation(|c| c.admin.web_ui = true);
        assert_eq!(v.key, "admin.web_ui");
        assert!(v.message.contains("admin.enabled"), "{}", v.message);
        let mut config = Config::default();
        config.admin.enabled = true;
        config.admin.web_ui = true;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn plantuml_urls_are_https_or_loopback_http_with_an_optional_path() {
        for good in [
            "",
            "https://plantuml.example.net",
            "https://plantuml.example.net/",
            "https://plantuml.example.net:8443/plantuml",
            "https://www.plantuml.com/plantuml",
            "http://localhost:8080",
            "http://127.0.0.1:8080/plantuml/",
            "http://[::1]:8080",
        ] {
            let mut config = Config::default();
            config.admin.web_plantuml_url = good.into();
            assert!(config.validate().is_ok(), "{good}");
        }
        for bad in [
            "http://plantuml.example.net",
            "https://",
            "https:///plantuml",
            "https://user@plantuml.example.net",
            "https://plantuml.example.net/plantuml?x=1",
            "https://plantuml.example.net/plantuml#top",
            "https://plantuml.example.net/a b",
            "ftp://plantuml.example.net",
            "plantuml.example.net",
        ] {
            let v = violation(|c| c.admin.web_plantuml_url = bad.into());
            assert_eq!(v.key, "admin.web_plantuml_url", "{bad}");
        }
    }

    /// JD-148 D-06: a session's lifetime and idle limit are whole hours
    /// from 1 to 8760 (a year), and the idle limit is not above the
    /// lifetime.
    #[test]
    fn sessions_have_a_lifetime_and_an_idle_limit_within_it() {
        let config = Config::default();
        assert_eq!(
            (
                config.admin.auth_session_lifetime_expiry,
                config.admin.auth_session_idle_expiry
            ),
            (168, 24)
        );
        for hours in [0, 8761] {
            let v = violation(|c| {
                c.admin.auth_session_lifetime_expiry = hours;
                c.admin.auth_session_idle_expiry = 1;
            });
            assert_eq!(v.key, "admin.auth_session_lifetime_expiry", "{hours}");
            let v = violation(|c| c.admin.auth_session_idle_expiry = hours);
            assert_eq!(v.key, "admin.auth_session_idle_expiry", "{hours}");
        }
        let v = violation(|c| {
            c.admin.auth_session_lifetime_expiry = 8;
            c.admin.auth_session_idle_expiry = 9;
        });
        assert_eq!(v.key, "admin.auth_session_idle_expiry");
        assert!(
            v.message.contains("admin.auth_session_lifetime_expiry"),
            "{}",
            v.message
        );
        let mut config = Config::default();
        config.admin.auth_session_lifetime_expiry = 8760;
        config.admin.auth_session_idle_expiry = 8760;
        assert!(config.validate().is_ok());
    }

    /// JD-148 D-05: `admin.session_hours` is retired: any value is
    /// accepted, and only a warning says it is ignored.
    #[test]
    fn the_retired_session_hours_is_accepted_with_a_warning() {
        let mut config = Config::default();
        assert!(
            !config
                .warnings()
                .iter()
                .any(|w| w.key == "admin.session_hours")
        );
        config.admin.session_hours = 0;
        config.admin.session_hours_set = true;
        assert!(config.validate().is_ok());
        let warned = config.warnings();
        let warning = warned
            .iter()
            .find(|w| w.key == "admin.session_hours")
            .unwrap();
        assert!(
            warning.message.contains("ignored")
                && warning
                    .message
                    .contains("admin.auth_session_lifetime_expiry"),
            "{}",
            warning.message
        );
    }

    #[test]
    fn device_credentials_last_one_day_to_a_year() {
        for days in [0, 366] {
            let v = violation(|c| c.admin.device_days = days);
            assert_eq!(v.key, "admin.device_days");
        }
        let mut config = Config::default();
        config.admin.device_days = 365;
        assert!(config.validate().is_ok());
        config.admin.device_days = 1;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn board_refreshes_wait_half_a_second_to_ten_seconds() {
        for ms in [0, 499, 10_001] {
            let v = violation(|c| c.admin.board_refresh_ms = ms);
            assert_eq!(v.key, "admin.board_refresh_ms", "{ms}");
        }
        let mut config = Config::default();
        assert_eq!(config.admin.board_refresh_ms, 1000);
        config.admin.board_refresh_ms = 500;
        assert!(config.validate().is_ok());
        config.admin.board_refresh_ms = 10_000;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn board_previews_wait_up_to_ten_seconds_and_zero_turns_them_off() {
        let v = violation(|c| c.admin.board_preview_ms = 10_001);
        assert_eq!(v.key, "admin.board_preview_ms");
        let mut config = Config::default();
        assert_eq!(config.admin.board_preview_ms, 2000);
        config.admin.board_preview_ms = 0;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn up_to_ten_projects_may_be_pinned_and_zero_is_none() {
        let v = violation(|c| c.admin.web_pinned_projects = 11);
        assert_eq!(v.key, "admin.web_pinned_projects");
        let mut config = Config::default();
        assert_eq!(config.admin.web_pinned_projects, 3);
        for limit in [0, 10] {
            config.admin.web_pinned_projects = limit;
            assert!(config.validate().is_ok(), "{limit}");
        }
    }

    #[test]
    fn on_this_page_lists_one_to_six_levels() {
        for depth in [0, 7] {
            let v = violation(|c| c.admin.web_toc_depth = depth);
            assert_eq!(v.key, "admin.web_toc_depth", "{depth}");
        }
        let mut config = Config::default();
        assert_eq!(config.admin.web_toc_depth, 3);
        for depth in [1, 6] {
            config.admin.web_toc_depth = depth;
            assert!(config.validate().is_ok(), "{depth}");
        }
    }

    #[test]
    fn the_text_width_is_forty_to_four_hundred_characters_or_zero_for_none() {
        for width in [1, 39, 401] {
            let v = violation(|c| c.admin.web_text_width = width);
            assert_eq!(v.key, "admin.web_text_width", "{width}");
        }
        let mut config = Config::default();
        assert_eq!(config.admin.web_text_width, 100);
        for width in [0, 40, 400] {
            config.admin.web_text_width = width;
            assert!(config.validate().is_ok(), "{width}");
        }
    }

    #[test]
    fn closed_statuses_default_to_done_rejected_and_superseded_without_warnings() {
        let config = Config::default();
        // In the order of documents.statuses.
        assert_eq!(
            config.documents.closed_statuses(),
            ["done", "superseded", "rejected"]
        );
        assert_eq!(config.warnings(), []);
    }

    #[test]
    fn empty_closed_statuses_warn_and_use_the_default() {
        let mut config = Config::default();
        config.documents.closed_statuses = Vec::new();
        assert!(config.validate().is_ok(), "a warning, not an error");
        assert_eq!(
            config.documents.closed_statuses(),
            ["done", "superseded", "rejected"]
        );
        let warnings = config.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].key, "documents.closed_statuses");
        assert!(warnings[0].message.contains("empty"), "{warnings:?}");
    }

    #[test]
    fn unknown_closed_statuses_warn_and_are_ignored() {
        let mut config = Config::default();
        config.documents.closed_statuses = vec!["done".into(), "nope".into()];
        assert!(config.validate().is_ok(), "a warning, not an error");
        assert_eq!(config.documents.closed_statuses(), ["done"]);
        let warnings = config.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains("\"nope\""), "{warnings:?}");
        assert_eq!(
            warnings[0].to_string(),
            format!("documents.closed_statuses: {}", warnings[0].message)
        );
    }

    #[test]
    fn default_closed_statuses_missing_from_custom_statuses_are_dropped_quietly() {
        let mut config = Config::default();
        config.documents.statuses = vec!["draft".into(), "done".into()];
        assert_eq!(config.documents.closed_statuses(), ["done"]);
        assert_eq!(
            config.warnings(),
            [],
            "the default was not chosen by the operator"
        );
    }

    #[test]
    fn active_statuses_must_be_listed_statuses_and_not_empty() {
        let empty = violation(|c| c.documents.active_statuses = Vec::new());
        assert_eq!(empty.key, "documents.active_statuses");
        assert!(empty.message.contains("must not be empty"), "{empty}");
        let unknown = violation(|c| {
            c.documents.active_statuses = vec!["draft".into(), "nope".into()];
        });
        assert_eq!(unknown.key, "documents.active_statuses");
        assert!(
            unknown
                .message
                .contains("\"nope\" is not one of documents.statuses"),
            "{unknown}"
        );
        // The default's names a server does not list are not an error.
        let mut config = Config::default();
        config.documents.statuses = vec!["draft".into(), "done".into()];
        assert_eq!(config.validate(), Ok(()));
        config.documents.statuses = vec!["open".into(), "done".into()];
        config.documents.default_status = "open".into();
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn editable_types_must_be_document_types_unless_left_at_the_default() {
        let unknown = violation(|c| {
            c.documents.editable_types = vec!["notes".into(), "memos".into()];
        });
        assert_eq!(unknown.key, "documents.editable_types");
        assert!(
            unknown
                .message
                .contains("\"memos\" is not one of documents.types"),
            "{unknown}"
        );
        // The default's names a server does not list are not an error.
        let mut config = Config::default();
        config.documents.types = vec!["home".into(), "plans".into()];
        assert_eq!(config.validate(), Ok(()));
        assert_eq!(config.warnings(), []);
        // An empty list is allowed: nothing is editable.
        let mut config = Config::default();
        config.documents.editable_types = Vec::new();
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn workflow_types_must_be_document_types_even_while_off() {
        let v = violation(|c| {
            c.status_workflow
                .types
                .insert("memos".into(), super::super::TypeWorkflow::default());
        });
        assert_eq!(v.key, "status_workflow.types");
        assert!(
            v.message
                .contains("\"memos\" is not one of documents.types"),
            "{v}"
        );
    }

    #[test]
    fn while_on_every_workflow_status_must_be_listed() {
        let on = |edit: &dyn Fn(&mut Config)| {
            violation(|c| {
                c.status_workflow.enabled = true;
                edit(c);
            })
        };
        let v = on(&|c| c.status_workflow.initial = vec!["nope".into()]);
        assert_eq!(v.key, "status_workflow.initial");
        assert!(
            v.message
                .contains("\"nope\" (in status_workflow.initial) is not one of documents.statuses"),
            "{v}"
        );
        let v = on(&|c| {
            c.status_workflow
                .transitions
                .insert("draft".into(), vec!["nope".into()]);
        });
        assert_eq!(v.key, "status_workflow.transitions");
        assert!(
            v.message.contains("status_workflow.transitions.draft"),
            "{v}"
        );
        let v = on(&|c| {
            c.status_workflow
                .transitions
                .insert("nope".into(), vec!["draft".into()]);
        });
        assert_eq!(v.key, "status_workflow.transitions");
        let v = on(&|c| {
            if let Some(issues) = c.status_workflow.types.get_mut("issues") {
                issues.initial = vec!["nope".into()];
            }
        });
        assert_eq!(v.key, "status_workflow.types");
        assert!(
            v.message.contains("status_workflow.types.issues.initial"),
            "{v}"
        );
        let v = on(&|c| c.status_workflow.initial = Vec::new());
        assert_eq!(v.key, "status_workflow.initial");
        assert!(v.message.contains("must not be empty"), "{v}");
        // 0.7.0's statuses lack in-progress: an error only while on, and
        // only where a listed status names it (approved's entry).
        let v = on(&|c| c.documents.statuses.retain(|s| s != "in-progress"));
        assert_eq!(v.key, "status_workflow.transitions");
        assert!(
            v.message
                .contains("\"in-progress\" (in status_workflow.transitions.approved)"),
            "{v}"
        );
        // A server's own types leave the defaults for other types alone.
        let mut config = Config::default();
        config.status_workflow.enabled = true;
        config.documents.types = vec!["home".into(), "plans".into()];
        config.documents.default_type = "home".into();
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn while_off_only_the_shape_is_checked() {
        let mut config = Config::default();
        config.documents.statuses.retain(|s| s != "in-progress");
        config.documents.active_statuses = vec!["draft".into()];
        config.status_workflow.initial = Vec::new();
        assert_eq!(config.validate(), Ok(()));
        assert!(Config::default().validate().is_ok());
        config.status_workflow.enabled = true;
        assert!(config.validate().is_err());
    }

    #[test]
    fn client_users_are_user_names() {
        for bad in ["Alice", "a b", "-x", "a/b"] {
            let v = violation(|c| c.client.user = bad.into());
            assert_eq!(v.key, "client.user", "{bad}");
        }
        let mut config = Config::default();
        config.client.user = "alice-2".into();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn max_files_must_be_positive() {
        let v = violation(|c| c.documents.max_files = 0);
        assert_eq!(v.key, "documents.max_files");
        let mut config = Config::default();
        config.documents.max_files = 1;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn max_document_bytes_must_be_positive() {
        let v = violation(|c| c.server.max_document_bytes = 0);
        assert_eq!(
            v,
            Violation::new("server.max_document_bytes", "must be greater than 0")
        );
    }

    #[test]
    fn storage_paths_must_be_absolute_when_set() {
        let v = violation(|c| c.storage.home = PathBuf::from("docs"));
        assert_eq!(v.key, "storage.home");
        assert_eq!(v.message, "\"docs\" must be an absolute path");
        let v = violation(|c| c.storage.state_dir = PathBuf::from("./state"));
        assert_eq!(v.key, "storage.state_dir");

        let mut config = Config::default();
        config.storage.home = PathBuf::from("/srv/joedocs");
        config.storage.state_dir = PathBuf::from("/var/lib/joedocs");
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn the_skills_directory_must_be_absolute_when_set() {
        let v = violation(|c| c.skills.dir = PathBuf::from("skills"));
        assert_eq!(
            v,
            Violation::new("skills.dir", "\"skills\" must be an absolute path")
        );
        let mut config = Config::default();
        config.skills.dir = PathBuf::from("/etc/joedocs/skills");
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn the_themes_directory_must_be_absolute_when_set() {
        let v = violation(|c| c.admin.web_themes_dir = PathBuf::from("themes"));
        assert_eq!(
            v,
            Violation::new(
                "admin.web_themes_dir",
                "\"themes\" must be an absolute path"
            )
        );
        let mut config = Config::default();
        config.admin.web_themes_dir = PathBuf::from("/etc/joedocs/themes");
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn types_and_statuses_must_be_unique_non_empty_slugs() {
        let v = violation(|c| c.documents.types.clear());
        assert_eq!(v, Violation::new("documents.types", "must not be empty"));
        let v = violation(|c| c.documents.types.push("Plans".into()));
        assert_eq!(v.key, "documents.types");
        assert!(v.message.contains("\"Plans\""), "{}", v.message);
        let v = violation(|c| c.documents.types.push("home".into()));
        assert_eq!(v.message, "\"home\" is listed twice");
        let v = violation(|c| c.documents.types.push("all".into()));
        assert!(v.message.contains("reserved"), "{}", v.message);
        let v = violation(|c| c.documents.statuses = vec!["in review".into()]);
        assert_eq!(v.key, "documents.statuses");
    }

    #[test]
    fn defaults_must_be_listed() {
        let v = violation(|c| c.documents.default_type = "memo".into());
        assert_eq!(
            v,
            Violation::new(
                "documents.default_type",
                "\"memo\" is not one of documents.types"
            )
        );
        let v = violation(|c| c.documents.default_status = "open".into());
        assert_eq!(v.key, "documents.default_status");
    }
}
