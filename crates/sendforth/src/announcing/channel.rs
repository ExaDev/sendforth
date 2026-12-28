//! What each kind of place takes: a function from the announcement to a request.

use crate::http::{Http, check_private, encoded};
use anyhow::{Context as _, Result, anyhow};
use hmac::{Hmac, KeyInit as _, Mac as _};
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport as _};
use reqwest::{Method, Url};
use sendforth_core::config::{Channel, MailEncryption};
use sendforth_core::pattern::Pattern;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::Sha256;

/// The facts about a release, which are also what a webhook gets.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Announcement {
    /// What happened.
    pub event: &'static str,
    pub repository: String,
    pub name: String,
    pub version: String,
    pub tag: String,
    pub commit: String,
    pub prerelease: bool,
    /// The release's page, or the repository's where there is none.
    pub url: String,
    pub title: String,
    pub message: String,
    pub notes: String,
}

impl Announcement {
    /// Fills a pattern with the facts.
    pub fn render(&self, pattern: &Pattern) -> Result<String> {
        let values = [
            ("name", self.name.as_str()),
            ("version", self.version.as_str()),
            ("tag", self.tag.as_str()),
            ("url", self.url.as_str()),
            ("notes", self.notes.as_str()),
        ];
        Ok(pattern.render(&values)?)
    }
}

/// What a body is written as.
enum Body {
    Json(Value),
    /// JSON as these bytes, which a signature is over.
    Signed(Vec<u8>),
    Form(Vec<(&'static str, String)>),
}

/// One request that announces a release.
struct Request {
    method: Method,
    url: String,
    /// The value of the header `authorization`.
    authorization: Option<String>,
    headers: Vec<(String, String)>,
    body: Body,
}

impl Request {
    fn post(url: String, body: Value) -> Self {
        Self { method: Method::POST, url, authorization: None, headers: Vec::new(), body: Body::Json(body) }
    }

    fn bearer(mut self, token: &str) -> Self {
        self.authorization = Some(format!("Bearer {token}"));
        self
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    fn send(self, alias: &str) -> Result<Value> {
        check_private(&self.url).map_err(|_| anyhow!("the address of {alias} is not an encrypted one"))?;
        let http = Http::new(self.authorization)?.hiding(alias);
        let response = http.send(&self.method, &self.url, &|mut request| {
            for (name, value) in &self.headers {
                request = request.header(name, value);
            }
            Ok(match &self.body {
                Body::Json(body) => request.json(body),
                Body::Signed(body) => request.header("content-type", "application/json").body(body.clone()),
                Body::Form(fields) => {
                    let pairs: Vec<String> = fields.iter().map(|(name, value)| format!("{name}={}", encoded(value))).collect();
                    request.header("content-type", "application/x-www-form-urlencoded").body(pairs.join("&"))
                }
            })
        })?;
        // Some answer with a word, and only Bluesky's first answer is needed.
        Ok(response.text().ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null))
    }
}

/// Something ready to be sent, so that whatever can be wrong with it is found before it is written down as sent.
pub(super) enum Ready {
    Request { request: Box<dyn FnOnce() -> Result<()>> },
    Mail { transport: SmtpTransport, message: Box<Message> },
}

impl Ready {
    /// Sends it.
    pub fn send(self) -> Result<()> {
        match self {
            Self::Request { request } => request(),
            Self::Mail { transport, message } => transport.send(&message).map(|_| ()).context("the mail server did not take the message"),
        }
    }
}

/// Whether `error` leaves open whether the place has the announcement.
pub(super) fn is_uncertain(error: &anyhow::Error) -> bool {
    if let Some(error) = error.downcast_ref::<lettre::transport::smtp::Error>() {
        return !(error.is_permanent() || error.is_transient() || error.is_client());
    }
    crate::http::is_uncertain(error) && !crate::http::never_arrived(error)
}

/// The signature of a body, as GitHub's own webhooks write theirs.
pub(super) fn signature(key: &str, body: &[u8]) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).map_err(|error| anyhow!("the signing key cannot be used: {error}"))?;
    mac.update(body);
    Ok(format!("sha256={}", crate::digest::hex(&mac.finalize().into_bytes())))
}

/// Prepares the announcement for a channel. `variable` is what holds its secret, and `id` is the same each time this announcement goes to it.
pub(super) fn prepare(channel: &Channel, announcement: &Announcement, variable: &str, alias: &str, id: &str) -> Result<Ready> {
    let given = std::env::var(variable).ok().filter(|secret| !secret.is_empty());
    let secret =
        || given.clone().with_context(|| format!("{variable} is not set; the documentation of `announce.channels` says what it holds"));
    let base = |server: &str| server.trim_end_matches('/').to_owned();
    let message = announcement.message.as_str();
    let request = match channel {
        Channel::Webhook { url, headers } => {
            let body = serde_json::to_vec(announcement)?;
            let mut request = Request::post(url.clone().map_or_else(secret, Ok)?, Value::Null);
            if let Some(key) = given.as_ref().filter(|_| url.is_some()) {
                request = request.header("x-sendforth-signature-256", &signature(key, &body)?);
            }
            request.headers.extend(headers.iter().map(|(name, value)| (name.clone(), value.clone())));
            request.body = Body::Signed(body);
            request
        }
        // Slack reads these three characters as its own marks.
        Channel::Slack { .. } => {
            Request::post(secret()?, json!({ "text": message.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }))
        }
        // The names in release notes must not call anyone.
        Channel::Discord { .. } => Request::post(secret()?, json!({ "content": message, "allowed_mentions": { "parse": [] } })),
        Channel::Mattermost { .. } | Channel::GoogleChat { .. } => Request::post(secret()?, json!({ "text": message })),
        Channel::Teams { .. } => {
            let card = json!({
                "type": "AdaptiveCard",
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "version": "1.4",
                "body": [
                    { "type": "TextBlock", "text": announcement.title, "weight": "Bolder", "size": "Medium", "wrap": true },
                    { "type": "TextBlock", "text": message, "wrap": true },
                ],
            });
            let attachment = json!({ "contentType": "application/vnd.microsoft.card.adaptive", "content": card });
            Request::post(secret()?, json!({ "type": "message", "attachments": [attachment] }))
        }
        Channel::Telegram { chat, server, .. } => {
            let url = format!("{}/bot{}/sendMessage", base(server), secret()?);
            Request::post(url, json!({ "chat_id": chat, "text": message }))
        }
        Channel::Mastodon { server, .. } => Request::post(format!("{}/api/v1/statuses", base(server)), json!({ "status": message }))
            .bearer(&secret()?)
            .header("idempotency-key", id),
        Channel::Matrix { server, room, .. } => {
            let url = format!("{}/_matrix/client/v3/rooms/{}/send/m.room.message/{}", base(server), encoded(room), encoded(id));
            let request = Request::post(url, json!({ "msgtype": "m.text", "body": message })).bearer(&secret()?);
            Request { method: Method::PUT, ..request }
        }
        Channel::Zulip { server, username, channel, topic, .. } => {
            let fields = vec![
                ("type", "stream".to_owned()),
                ("to", channel.clone()),
                ("topic", announcement.render(topic)?),
                ("content", message.to_owned()),
            ];
            let request = Request::post(format!("{}/api/v1/messages", base(server)), Value::Null);
            Request { authorization: Some(crate::http::basic(username, &secret()?)), body: Body::Form(fields), ..request }
        }
        Channel::Discourse { server, username, category, .. } => Request::post(
            format!("{}/posts.json", base(server)),
            json!({ "title": announcement.title, "raw": message, "category": category }),
        )
        .header("api-key", &secret()?)
        .header("api-username", username),
        Channel::Bluesky { username, server, .. } => return bluesky(&base(server), username, &secret()?, announcement, alias),
        Channel::Email { host, port, encryption, username, sender, receivers, .. } => {
            let mut builder = match encryption {
                MailEncryption::Tls => SmtpTransport::relay(host)?,
                MailEncryption::Starttls => SmtpTransport::starttls_relay(host)?,
                MailEncryption::None => SmtpTransport::builder_dangerous(host),
            };
            if let Some(port) = port {
                builder = builder.port(*port);
            }
            if let Some(username) = username {
                let is_local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
                anyhow::ensure!(
                    *encryption != MailEncryption::None || is_local,
                    "the connection to {host} is not encrypted, so no password is sent over it"
                );
                builder = builder.credentials(Credentials::new(username.clone(), secret()?));
            }
            let address = |text: &String| text.parse::<Mailbox>().with_context(|| format!("`{text}` is not an email address"));
            let mut mail =
                Message::builder().from(address(sender)?).subject(&announcement.title).message_id(Some(format!("<{id}@sendforth>")));
            for receiver in receivers {
                mail = mail.to(address(receiver)?);
            }
            let message = Box::new(mail.body(message.to_owned()).context("the message is not one that can be mailed")?);
            let transport = builder.build();
            let answers = transport.test_connection().with_context(|| format!("the mail server {host} cannot be reached"))?;
            anyhow::ensure!(answers, "the mail server {host} does not answer");
            return Ok(Ready::Mail { transport, message });
        }
    };
    Url::parse(&request.url).map_err(|_| anyhow!("the address of {alias} is not one"))?;
    let alias = alias.to_owned();
    Ok(Ready::Request { request: Box::new(move || request.send(&alias).map(|_| ())) })
}

/// Signs in to Bluesky, and prepares the post with its link as one that can be followed.
fn bluesky(server: &str, username: &str, password: &str, announcement: &Announcement, alias: &str) -> Result<Ready> {
    let session =
        Request::post(format!("{server}/xrpc/com.atproto.server.createSession"), json!({ "identifier": username, "password": password }));
    let session = session.send(alias)?;
    let part =
        |name: &str| session.get(name).and_then(Value::as_str).with_context(|| format!("{alias} gave no `{name}` when it signed in"));
    let (token, did) = (part("accessJwt")?.to_owned(), part("did")?.to_owned());
    let text = &announcement.message;
    // The service counts in bytes, and makes no link of an address by itself.
    let links: Vec<Value> = text
        .find(&announcement.url)
        .filter(|_| !announcement.url.is_empty())
        .map(|start| {
            json!({
                "index": { "byteStart": start, "byteEnd": start + announcement.url.len() },
                "features": [{ "$type": "app.bsky.richtext.facet#link", "uri": announcement.url }],
            })
        })
        .into_iter()
        .collect();
    let now = rfc3339(std::time::SystemTime::now())?;
    let record = json!({ "$type": "app.bsky.feed.post", "text": text, "createdAt": now, "facets": links });
    let body = json!({ "repo": did, "collection": "app.bsky.feed.post", "record": record });
    let request = Request::post(format!("{server}/xrpc/com.atproto.repo.createRecord"), body).bearer(&token);
    let alias = alias.to_owned();
    Ok(Ready::Request { request: Box::new(move || request.send(&alias).map(|_| ())) })
}

/// A time as `2026-01-31T12:00:00Z`.
fn rfc3339(time: std::time::SystemTime) -> Result<String> {
    let seconds: i64 = time.duration_since(std::time::UNIX_EPOCH).context("the clock is set before 1970")?.as_secs().try_into()?;
    let of_day = seconds.rem_euclid(86_400);
    Ok(format!("{}T{:02}:{:02}:{:02}Z", sendforth_core::changelog::date(seconds), of_day / 3600, of_day / 60 % 60, of_day % 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_the_one_that_other_tools_compute() {
        // The example in GitHub's documentation of its webhooks.
        assert_eq!(
            signature("It's a Secret to Everybody", b"Hello, World!").unwrap(),
            "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17"
        );
    }

    #[test]
    fn a_time_is_written_to_the_second() {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_798_761_599);
        assert_eq!(rfc3339(time).unwrap(), "2026-12-31T23:59:59Z");
    }
}
