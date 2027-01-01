//! The sample's person, for `scratch_seed.rs` (JD-173): signs in to the web
//! interface with a one-time password, sets up an authenticator, and
//! approves with a code, sends feedback, withdraws, and answers questions
//! (JD-179), as no agent can. The
//! password it sets is dropped with it: `joedocs user reset-password` gives a
//! new one.

use std::error::Error;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use joedocs::totp;
use reqwest::{Response, header};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub(crate) struct Approver {
    pub(crate) name: String,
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
            name: user.to_owned(),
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
        let code = this.code().await?;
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
        let code = self.code().await?;
        let page = format!("/admin/documents/{id}/approvals/new");
        self.submit(&page, "approval-form", &[("note", note), ("code", &code)])
            .await
    }

    /// Sends feedback on what the main file of the document `id` asks.
    pub(crate) async fn feedback(&mut self, id: &str, text: &str) -> Result<()> {
        let page = format!("/admin/documents/{id}/approvals/new");
        self.submit(&page, "comment-form", &[("content", text)])
            .await
    }

    /// Withdraws approval `number` of the document `id`, with `reason`.
    pub(crate) async fn withdraw(&mut self, id: &str, number: u64, reason: &str) -> Result<()> {
        let code = self.code().await?;
        let page = format!("/admin/documents/{id}/approvals/{number}/withdraw");
        let fields = [("reason", reason), ("code", &code)];
        self.submit(&page, "approval-withdraw", &fields).await
    }

    /// Answers questions of `file` of the document `id` (the main file when
    /// empty), each given as its ID, the answer and a comment on it, and sends
    /// them as `submit` or as `feedback`.
    pub(crate) async fn answer(
        &mut self,
        id: &str,
        file: &str,
        given: &[(&str, &str, &str)],
        how: &str,
    ) -> Result<()> {
        let at = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
        let given: Vec<Value> = given
            .iter()
            .map(|(question, answer, comment)| {
                json!({ "question": question, "answer": answer, "comment": comment, "at": at })
            })
            .collect();
        let given = Value::from(given).to_string();
        self.send_answers(id, file, "", &given).await?;
        self.send_answers(id, file, &format!("/{how}"), "").await
    }

    /// Takes back the answers in comment `number` of the document `id`.
    pub(crate) async fn revoke(&mut self, id: &str, number: u64) -> Result<()> {
        let csrf = self.csrf(id).await?;
        let path = format!("/admin/documents/{id}/answers/{number}/revoke");
        self.post(&path, &[("csrf", &csrf)]).await
    }

    /// Posts to a route of the answers to `file`, with the form as it is now.
    async fn send_answers(&mut self, id: &str, file: &str, route: &str, given: &str) -> Result<()> {
        let csrf = self.csrf(id).await?;
        let answers = format!("/admin/documents/{id}/answers");
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("file", file)
            .finish();
        let form: Value = serde_json::from_str(&self.get(&format!("{answers}?{query}")).await?)?;
        let (revision, base) = (form["revision"].to_string(), form["base"].to_string());
        let mut fields = vec![
            ("csrf", csrf.as_str()),
            ("file", file),
            ("revision", &revision),
        ];
        if given.is_empty() {
            fields.push(("state", form["state"].as_str().unwrap_or_default()));
        } else {
            fields.extend([("base", base.as_str()), ("answers", given)]);
        }
        let path = format!("{answers}{route}");
        let reply = self.send(&path, &fields).await?;
        if reply.status() != 200 {
            return Err(format!("POST {path} answered {}", reply.text().await?).into());
        }
        Ok(())
    }

    /// The form token of the page of the document `id`.
    async fn csrf(&mut self, id: &str) -> Result<String> {
        let page = self.get(&format!("/admin/documents/{id}")).await?;
        let token = between(&page, "name=\"csrf\" value=\"", "\"");
        Ok(token.ok_or("the page has no form token")?.to_owned())
    }

    /// Fills in and sends the form of `page` with this `class`, its hidden
    /// fields as they are.
    async fn submit(&mut self, page: &str, class: &str, filled: &[(&str, &str)]) -> Result<()> {
        let page = self.get(page).await?;
        let form = between(&page, &format!("class=\"stack {class}\""), "</form>")
            .ok_or(format!("the page has no form {class}"))?;
        let head = page
            .split(form)
            .next()
            .and_then(|before| before.rsplit("action=\"").next())
            .and_then(|rest| rest.split('"').next())
            .ok_or("the form has no address")?
            .to_owned();
        let mut fields = filled.to_vec();
        for input in form.split("<input type=\"hidden\" name=\"").skip(1) {
            let (name, rest) = input.split_once('"').ok_or("a field with no name")?;
            let value = between(rest, "value=\"", "\"").ok_or("a field with no value")?;
            // The sample's requests hold nothing that HTML escapes.
            fields.push((name, value));
        }
        self.post(&head, &fields).await
    }

    /// A code that was not used yet. The server takes the next step's too, so
    /// a third code in a row waits, up to half a minute.
    async fn code(&mut self) -> Result<String> {
        loop {
            let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
            let current = totp::step_at(now);
            if self.step <= current {
                self.step = current.max(self.step + 1);
                return Ok(totp::code(&self.secret, self.step));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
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
        let reply = self.send(path, fields).await?;
        if !reply.status().is_redirection() {
            return Err(format!("POST {path} answered {}", reply.status()).into());
        }
        Ok(())
    }

    async fn send(&mut self, path: &str, fields: &[(&str, &str)]) -> Result<Response> {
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
        Ok(reply)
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
