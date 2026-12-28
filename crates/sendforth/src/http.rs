//! HTTP requests whose failures say what was asked, and which wait out a server that is busy.

use anyhow::{Context as _, Result, bail};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use std::io::Read as _;
use std::time::Duration;

/// How often a request is sent before its failure is final.
const ATTEMPTS: u32 = 5;

/// The longest a server may ask to be left alone, unless the caller is more patient. A longer wait is an error that names the wait.
const LONGEST_WAIT: Duration = Duration::from_secs(300);

/// The answer to a request that the server refused.
#[derive(Debug, thiserror::Error)]
#[error("{method} {url} was refused with {status}: {message}")]
pub struct Refused {
    method: Method,
    url: String,
    /// The HTTP status.
    pub status: StatusCode,
    message: String,
}

/// Sends requests to one service.
#[derive(Clone, Debug)]
pub struct Http {
    client: Client,
    authorization: Option<String>,
    patience: Duration,
}

impl Http {
    /// A client that sends `authorization` with every request, or nothing.
    ///
    /// # Errors
    ///
    /// Fails when the system's TLS setup cannot be read.
    pub fn new(authorization: Option<String>) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("sendforth/", env!("CARGO_PKG_VERSION")))
            // An upload takes as long as its size and the line allow, so only the connection has a limit.
            .timeout(None)
            .connect_timeout(Duration::from_secs(30))
            .build()
            .context("the HTTP client cannot start")?;
        Ok(Self { client, authorization, patience: LONGEST_WAIT })
    }

    /// The same client, which waits for up to `patience` when a server asks it to.
    #[must_use]
    pub const fn patient(mut self, patience: Duration) -> Self {
        self.patience = patience;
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
        let mut attempt = 1;
        loop {
            let mut request = self.client.request(method.clone(), url);
            if let Some(authorization) = &self.authorization {
                request = request.header("authorization", authorization);
            }
            // The address may carry a query, but never a credential: those go in the header above.
            let response = prepare(request)?.send().with_context(|| format!("{method} {url}"));
            let wait = match &response {
                Ok(response) if response.status().is_success() || response.status().is_redirection() => None,
                Ok(response) => busy(method, response, attempt),
                // A request that changes something may have arrived although its answer did not, so only the others are sent again.
                Err(_) => (*method == Method::GET || *method == Method::HEAD).then(|| backoff(attempt)),
            };
            match wait {
                Some(wait) if attempt < ATTEMPTS && wait <= self.patience => std::thread::sleep(wait),
                _ => {
                    let response = response?;
                    let status = response.status();
                    if status.is_client_error() || status.is_server_error() {
                        return Err(Refused { method: method.clone(), url: url.to_owned(), status, message: explain(response) }.into());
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
    let detail =
        ["/message", "/error", "/errors/0/detail", "/detail", "/error_description"].iter().find_map(|at| json.pointer(at)?.as_str());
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
