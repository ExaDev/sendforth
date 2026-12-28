//! HTTP requests whose failures say what was asked, and which wait out a server that is busy.

use anyhow::{Context as _, Result, bail};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::redirect::Policy;
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use std::io::Read as _;
use std::time::Duration;

/// How often a request is sent before its failure is final.
const ATTEMPTS: u32 = 5;

/// The longest a server may ask to be left alone. A longer wait is an error, and the caller decides about it.
const LONGEST_WAIT: Duration = Duration::from_secs(300);

/// How many times a request is led on to another address.
const REDIRECTS: usize = 10;

/// The answer to a request that the server refused.
#[derive(Debug, thiserror::Error)]
#[error("{method} {url} was refused with {status}: {message}")]
pub struct Refused {
    method: Method,
    url: String,
    /// The HTTP status.
    pub status: StatusCode,
    message: String,
    /// How long the server asked to be left alone.
    again: Option<Duration>,
}

/// Sends requests to one service.
#[derive(Clone, Debug)]
pub struct Http {
    /// For requests that only read, which may be led to another host. The credential stays behind then.
    reader: Client,
    /// For requests that change something.
    writer: Client,
    authorization: Option<String>,
    patience: Duration,
    /// Whether the caller gets an answer that leads elsewhere.
    direct: bool,
}

impl Http {
    /// A client that sends `authorization` with every request, or nothing.
    ///
    /// # Errors
    ///
    /// Fails when the system's TLS setup cannot be read.
    pub fn new(authorization: Option<String>) -> Result<Self> {
        // Its body can hold a credential, so it never goes to another host. The other statuses would turn it into a request that changes nothing and seems to have worked.
        let same_request = Policy::custom(|attempt| {
            let keeps = matches!(attempt.status(), StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT);
            let stays = attempt.previous().first().is_some_and(|first| first.origin() == attempt.url().origin());
            if keeps && stays && attempt.previous().len() < REDIRECTS { attempt.follow() } else { attempt.stop() }
        });
        let (reader, writer) = (client(Policy::limited(REDIRECTS))?, client(same_request)?);
        Ok(Self { reader, writer, authorization, patience: LONGEST_WAIT, direct: false })
    }

    /// A client without a credential that is led nowhere. An answer that names another address is a result, whose `location` header the caller reads.
    ///
    /// # Errors
    ///
    /// Fails when the system's TLS setup cannot be read.
    pub fn direct() -> Result<Self> {
        let client = client(Policy::none())?;
        Ok(Self { reader: client.clone(), writer: client, authorization: None, patience: LONGEST_WAIT, direct: true })
    }

    /// The same client, which waits for no server. [`asked_to_wait`] tells the caller for how long to.
    #[must_use]
    pub const fn impatient(mut self) -> Self {
        self.patience = Duration::ZERO;
        self
    }

    /// Whether requests carry a credential.
    #[must_use]
    pub const fn is_authorised(&self) -> bool {
        self.authorization.is_some()
    }

    /// Sends a request, and sends it again when the server is busy or limits the rate. `prepare` adds the headers and the body each time.
    ///
    /// # Errors
    ///
    /// Fails with [`Refused`] when the server refuses, and otherwise when it cannot be reached.
    pub fn send(&self, method: &Method, url: &str, prepare: &dyn Fn(RequestBuilder) -> Result<RequestBuilder>) -> Result<Response> {
        let reads = *method == Method::GET || *method == Method::HEAD;
        let client = if reads { &self.reader } else { &self.writer };
        let mut attempt = 1;
        loop {
            let mut request = client.request(method.clone(), url);
            if let Some(authorization) = &self.authorization {
                request = request.header("authorization", authorization);
            }
            // The address may carry a query, but never a credential: those go in the header above.
            let response = prepare(request)?.send().with_context(|| format!("{method} {url}"));
            let wait = match &response {
                Ok(response) if response.status().is_success() || response.status().is_redirection() => None,
                Ok(response) => busy(method, response, attempt),
                // A request that changes something may have arrived although its answer did not, so only the others are sent again.
                Err(_) => reads.then(|| backoff(attempt)),
            };
            match wait {
                Some(wait) if attempt < ATTEMPTS && wait <= self.patience => std::thread::sleep(wait),
                _ => {
                    let response = response?;
                    let status = response.status();
                    if status.is_client_error() || status.is_server_error() || (status.is_redirection() && !reads && !self.direct) {
                        let again = wait.filter(|_| !is_gateway(status));
                        let message = explain(response);
                        return Err(Refused { method: method.clone(), url: url.to_owned(), status, message, again }.into());
                    }
                    return Ok(response);
                }
            }
            attempt += 1;
        }
    }

    /// Gets a JSON document, or `None` when there is none at the address.
    ///
    /// # Errors
    ///
    /// Fails when the server refuses for another reason, cannot be reached or answers with something else.
    pub fn get<T: DeserializeOwned>(&self, url: &str) -> Result<Option<T>> {
        self.get_as(url, "application/json")
    }

    /// Gets a JSON document of the kind `accept` names, or `None` when there is none at the address.
    ///
    /// # Errors
    ///
    /// Fails when the server refuses for another reason, cannot be reached or answers with something else.
    pub fn get_as<T: DeserializeOwned>(&self, url: &str, accept: &str) -> Result<Option<T>> {
        match self.send(&Method::GET, url, &|request| Ok(request.header("accept", accept))) {
            Ok(response) => read(response).map(Some),
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) || is_refused(&error, StatusCode::GONE) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Sends a JSON document and reads the JSON answer.
    ///
    /// # Errors
    ///
    /// Fails when the server refuses, cannot be reached or answers with something else.
    pub fn json<T: DeserializeOwned>(&self, method: &Method, url: &str, body: &serde_json::Value) -> Result<T> {
        read(self.send(method, url, &|request| Ok(request.json(body)))?)
    }

    /// Sends a JSON document, or nothing, and ignores the answer.
    ///
    /// # Errors
    ///
    /// Fails when the server refuses or cannot be reached.
    pub fn tell(&self, method: &Method, url: &str, body: Option<&serde_json::Value>) -> Result<()> {
        self.send(method, url, &|request| Ok(if let Some(body) = body { request.json(body) } else { request })).map(|_| ())
    }
}

fn client(policy: Policy) -> Result<Client> {
    Client::builder()
        .user_agent(concat!("sendforth/", env!("CARGO_PKG_VERSION")))
        // An upload takes as long as its size and the line allow, so only the connection has a limit.
        .timeout(None)
        .connect_timeout(Duration::from_secs(30))
        .redirect(policy)
        .build()
        .context("the HTTP client cannot start")
}

/// Reads a JSON answer.
///
/// # Errors
///
/// Fails when the answer is not JSON of this shape.
pub fn read<T: DeserializeOwned>(response: Response) -> Result<T> {
    let url = response.url().clone();
    let text = response.text().with_context(|| format!("{url} stopped answering"))?;
    let mut json = serde_json::Deserializer::from_str(&text);
    serde_path_to_error::deserialize(&mut json).with_context(|| format!("{url} answered with something unexpected"))
}

/// Whether `error` is the server's refusal with this status.
#[must_use]
pub fn is_refused(error: &anyhow::Error, status: StatusCode) -> bool {
    error.downcast_ref::<Refused>().is_some_and(|refused| refused.status == status)
}

/// How long the server asked to be left alone, when it refused because it had been asked too much.
#[must_use]
pub fn asked_to_wait(error: &anyhow::Error) -> Option<Duration> {
    error.downcast_ref::<Refused>()?.again
}

/// Whether the status comes from something in front of the server, which says nothing about what the server did.
const fn is_gateway(status: StatusCode) -> bool {
    matches!(status, StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT)
}

/// Whether `error` leaves open what became of the request.
#[must_use]
pub fn is_uncertain(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refused>().is_none_or(|refused| is_gateway(refused.status))
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(1 << attempt.min(6))
}

/// How long to wait when the server says it is busy, or `None` when the refusal is final.
fn busy(method: &Method, response: &Response, attempt: u32) -> Option<Duration> {
    let header = |name: &str| response.headers().get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    let limited = header("x-ratelimit-remaining") == Some(0) || header("retry-after").is_some();
    match response.status() {
        StatusCode::TOO_MANY_REQUESTS => {}
        StatusCode::FORBIDDEN if limited => {}
        // What was behind the gateway may have done what a request asked, so one that makes something is not made twice.
        status if is_gateway(status) && !matches!(*method, Method::POST | Method::PUT) => {}
        _ => return None,
    }
    if let Some(seconds) = header("retry-after") {
        return Some(Duration::from_secs(seconds));
    }
    // The header may also be a date, and crates.io sends one.
    let date = response.headers().get("retry-after").and_then(|value| httpdate::parse_http_date(value.to_str().ok()?).ok());
    if let Some(date) = date {
        // One second more, because the date has no fractions. A date in the past means now.
        return Some(date.duration_since(std::time::SystemTime::now()).unwrap_or_default() + Duration::from_secs(1));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let reset = header("x-ratelimit-reset").filter(|_| header("x-ratelimit-remaining") == Some(0));
    Some(reset.map_or_else(|| backoff(attempt), |reset| Duration::from_secs(reset.saturating_sub(now) + 1)))
}

/// The part of a refusal that says why, on one line.
fn explain(response: Response) -> String {
    let mut text = String::new();
    // The status alone is reported when the rest of the answer cannot be read.
    response.take(16 * 1024).read_to_string(&mut text).ok();
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return text.split_whitespace().take(60).collect::<Vec<_>>().join(" ");
    };
    let detail = ["/message", "/error", "/error/message", "/errors/0/detail", "/detail", "/error_description"]
        .iter()
        .find_map(|at| json.pointer(at)?.as_str());
    let more = json.pointer("/errors").filter(|_| detail.is_some_and(|detail| detail.contains("Validation"))).map(ToString::to_string);
    [detail.map(str::to_owned), more].into_iter().flatten().reduce(|all, next| format!("{all} {next}")).unwrap_or_else(|| json.to_string())
}

/// Checks that an address is encrypted, or on this machine, before a credential is sent to it.
///
/// # Errors
///
/// Fails when it is neither.
pub fn check_private(url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url).with_context(|| format!("`{url}` is not an address"))?;
    let local = parsed.host_str().is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "[::1]"));
    if parsed.scheme() != "https" && !local {
        bail!("`{url}` is not encrypted, so no credential is sent to it");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tiny_http::{Header, Response, Server};

    /// The requests that a server got, each with whether it had a credential.
    type Requests = Arc<Mutex<Vec<(String, bool)>>>;

    /// A server that leads `/away/<status>` to `target` and `/here/<status>` to itself, and answers `{}` otherwise. Returns its address and the requests it got.
    fn serve(target: &str) -> (String, Requests) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let (seen, target) = (Arc::new(Mutex::new(Vec::new())), target.to_owned());
        let shared = Arc::clone(&seen);
        std::thread::spawn(move || {
            for request in server.incoming_requests() {
                let authorised = request.headers().iter().any(|header| header.field.equiv("authorization"));
                shared.lock().unwrap().push((format!("{} {}", request.method(), request.url()), authorised));
                let parts: Vec<String> = request.url().split('/').map(str::to_owned).collect();
                let response = Response::from_string("{}");
                let response = match parts.as_slice() {
                    [_, place, status] => {
                        let to = if place == "away" { format!("{target}/there") } else { "/there".to_owned() };
                        let location = Header::from_bytes("location", to).unwrap();
                        response.with_status_code(status.parse::<u16>().unwrap()).with_header(location)
                    }
                    _ => response,
                };
                request.respond(response).ok();
            }
        });
        (url, seen)
    }

    #[test]
    fn a_change_is_not_led_to_another_host() {
        let (other, seen) = serve("");
        let (url, own) = serve(&other);
        let http = Http::new(Some("secret".to_owned())).unwrap();
        let body = serde_json::json!({ "token": "secret" });
        for method in [Method::POST, Method::PUT] {
            for status in [301, 302, 303, 307, 308] {
                assert!(http.json::<serde_json::Value>(&method, &format!("{url}/away/{status}"), &body).is_err(), "{method} {status}");
            }
            for status in [301, 302, 303] {
                assert!(http.json::<serde_json::Value>(&method, &format!("{url}/here/{status}"), &body).is_err(), "{method} {status}");
            }
            // A renamed repository is somewhere else on the same host.
            assert!(http.json::<serde_json::Value>(&method, &format!("{url}/here/307"), &body).is_ok());
        }
        // A caller that asks for it gets the address instead, and nothing goes there.
        let answer = Http::direct().unwrap().send(&Method::POST, &format!("{url}/away/303"), &Ok).unwrap();
        assert_eq!(answer.headers()["location"], format!("{other}/there"));
        assert_eq!(*seen.lock().unwrap(), []);
        assert!(own.lock().unwrap().contains(&("PUT /there".to_owned(), true)));
        assert!(http.get::<serde_json::Value>(&format!("{url}/away/302")).is_ok());
        assert_eq!(*seen.lock().unwrap(), [("GET /there".to_owned(), false)]);
    }
}
