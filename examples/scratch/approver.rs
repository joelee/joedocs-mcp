//! The sample's person, for `scratch_seed.rs` (JD-173): signs in to the web
//! interface with a one-time password, sets up an authenticator, and
//! approves a request with a code, as no agent can. The password it sets is
//! dropped with it: `joedocs user reset-password` gives a new one.

use std::error::Error;
use std::time::{SystemTime, UNIX_EPOCH};

use joedocs::totp;
use reqwest::{Response, header};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub(crate) struct Approver {
    http: reqwest::Client,
    /// The server's address, such as `http://127.0.0.1:8760`.
    server: String,
    cookies: Vec<(String, String)>,
    secret: Vec<u8>,
    /// The time step of the last code used: each works once.
    step: i64,
}

impl Approver {
    /// Signs `user` in for the first time, with their one-time password.
    pub(crate) async fn sign_in(server: &str, user: &str, one_time: &str) -> Result<Self> {
        let mut this = Self {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            server: server.to_owned(),
            cookies: Vec::new(),
            secret: Vec::new(),
            step: 0,
        };
        let fields = [("user", user), ("password", one_time)];
        this.post("/admin/sign-in", &fields).await?;
        let page = this.get("/admin/setup").await?;
        let secret = between(&page, "id=\"totp-secret\">", "<").ok_or("no authenticator secret")?;
        this.secret = totp::base32_decode(secret.trim()).ok_or("a bad authenticator secret")?;
        let password = format!("{one_time} {one_time}");
        let code = this.code()?;
        let fields = [
            ("code", code.as_str()),
            ("password", &password),
            ("password_again", &password),
        ];
        this.post("/admin/setup", &fields).await?;
        Ok(this)
    }

    /// Approves what the main file of the document `id` asks, with `note`.
    pub(crate) async fn approve(&mut self, id: &str, note: &str) -> Result<()> {
        let page = self
            .get(&format!("/admin/documents/{id}/approvals/new"))
            .await?;
        let form = between(&page, "class=\"stack approval-form\"", "</form>")
            .ok_or("the page has no form to approve with")?;
        let head = page
            .split(form)
            .next()
            .and_then(|before| before.rsplit("action=\"").next())
            .and_then(|rest| rest.split('"').next())
            .ok_or("the form has no address")?
            .to_owned();
        let code = self.code()?;
        let mut fields = vec![("note", note), ("code", code.as_str())];
        for input in form.split("<input type=\"hidden\" name=\"").skip(1) {
            let (name, rest) = input.split_once('"').ok_or("a field with no name")?;
            let value = between(rest, "value=\"", "\"").ok_or("a field with no value")?;
            // The sample's requests hold nothing that HTML escapes.
            fields.push((name, value));
        }
        self.post(&head, &fields).await
    }

    /// A code that was not used yet. The server takes the next step's too.
    fn code(&mut self) -> Result<String> {
        let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        self.step = totp::step_at(now).max(self.step + 1);
        Ok(totp::code(&self.secret, self.step))
    }

    async fn get(&mut self, path: &str) -> Result<String> {
        let reply = self
            .http
            .get(format!("{}{path}", self.server))
            .header(header::COOKIE, self.cookie())
            .send()
            .await?;
        self.keep_cookies(&reply);
        if reply.status() != 200 {
            return Err(format!("GET {path} answered {}", reply.status()).into());
        }
        Ok(reply.text().await?)
    }

    /// Sends a form, which must be answered with a redirect.
    async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Result<()> {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let reply = self
            .http
            .post(format!("{}{path}", self.server))
            .header(header::COOKIE, self.cookie())
            .header(header::ORIGIN, &self.server)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        self.keep_cookies(&reply);
        if !reply.status().is_redirection() {
            return Err(format!("POST {path} answered {}", reply.status()).into());
        }
        Ok(())
    }

    fn cookie(&self) -> String {
        let pairs: Vec<String> = self
            .cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        pairs.join("; ")
    }

    fn keep_cookies(&mut self, reply: &Response) {
        for set in reply.headers().get_all(header::SET_COOKIE) {
            let pair = set.to_str().unwrap_or_default().split(';').next();
            if let Some((name, value)) = pair.and_then(|pair| pair.split_once('=')) {
                self.cookies.retain(|(kept, _)| kept != name);
                self.cookies.push((name.to_owned(), value.to_owned()));
            }
        }
    }
}

/// The text after `start`, up to `end`.
fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    rest.split_once(end).map(|(found, _)| found)
}
