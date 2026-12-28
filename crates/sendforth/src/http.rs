//! HTTP requests whose failures say what was asked, and which wait out a server that is busy.

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::blocking::{Client, ClientBuilder, RequestBuilder, Response};
use reqwest::redirect::Policy;
use reqwest::{Certificate, Identity, Method, StatusCode};
use serde::de::DeserializeOwned;
use std::io::Read as _;
use std::path::Path;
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
#[derive(Clone)]
pub struct Http {
    /// For requests that only read. It follows no redirect by itself, because it would know only some of the headers that hold a credential.
    reader: Client,
    /// For requests that change something.
    writer: Client,
    /// The headers that go to the service and to no other one, with their values.
    credentials: Vec<(String, String)>,
    patience: Duration,
    /// Whether the caller gets an answer that leads elsewhere.
    direct: bool,
    /// What errors call the service, when its addresses are credentials themselves.
    alias: Option<String>,
}

impl std::fmt::Debug for Http {
    // The credential stays out of whatever prints this.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Http").field("authorised", &self.is_authorised()).field("alias", &self.alias).finish_non_exhaustive()
    }
}

/// The files that prove who the two ends of a connection are, where the system's own do not.
#[derive(Clone, Copy, Debug, Default)]
pub struct Trust<'a> {
    /// Certificates in PEM form to trust besides the system's.
    pub authorities: Option<&'a Path>,
    /// This side's certificate and private key, in one PEM file.
    pub identity: Option<&'a Path>,
}

impl Http {
    /// A client that sends `authorization` with every request, or nothing.
    ///
    /// # Errors
    ///
    /// Fails when the system's TLS setup cannot be read.
    pub fn new(authorization: Option<String>) -> Result<Self> {
        Self::trusting(authorization, Trust::default())
    }

    /// A client that sends `authorization` with every request, or nothing, and trusts what `trust` says.
    ///
    /// # Errors
    ///
    /// Fails when a certificate file cannot be read.
    pub fn trusting(authorization: Option<String>, trust: Trust<'_>) -> Result<Self> {
        let read = |path: &Path| std::fs::read(path).with_context(|| format!("{} cannot be read", path.display()));
        let mut certificates = Vec::new();
        if let Some(path) = trust.authorities {
            certificates =
                Certificate::from_pem_bundle(&read(path)?).with_context(|| format!("{} holds no certificate", path.display()))?;
        }
        let identity = match trust.identity {
            Some(path) => {
                let identity = Identity::from_pem(&read(path)?);
                Some(identity.with_context(|| format!("{} holds no certificate with its key", path.display()))?)
            }
            None => None,
        };
        let prepare = |builder: ClientBuilder| {
            let builder = if certificates.is_empty() { builder } else { builder.tls_certs_merge(certificates.clone()) };
            if let Some(identity) = &identity { builder.identity(identity.clone()) } else { builder }
        };
        Self::with(authorization.map(|value| ("authorization".to_owned(), value)).into_iter().collect(), &prepare)
    }

    /// A client that sends a credential in a header of the service's own.
    ///
    /// # Errors
    ///
    /// Fails when the system's TLS setup cannot be read.
    pub fn with_header(name: &'static str, value: String) -> Result<Self> {
        Self::with(vec![(name.to_owned(), value)], &|builder| builder)
    }

    fn with(credentials: Vec<(String, String)>, prepare: &dyn Fn(ClientBuilder) -> ClientBuilder) -> Result<Self> {
        let client = |policy| {
            let builder = Client::builder()
                .user_agent(concat!("sendforth/", env!("CARGO_PKG_VERSION")))
                // An upload takes as long as its size and the line allow, so only the connection has a limit.
                .timeout(None)
                .connect_timeout(Duration::from_secs(30))
                .redirect(policy);
            prepare(builder).build().context("the HTTP client cannot start")
        };
        // Its body can hold a credential, so it never goes to another host. The other statuses would turn it into a request that changes nothing and seems to have worked.
        let same_request = Policy::custom(|attempt| {
            let keeps = matches!(attempt.status(), StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT);
            let stays = attempt.previous().first().is_some_and(|first| first.origin() == attempt.url().origin());
            if keeps && stays && attempt.previous().len() < REDIRECTS { attempt.follow() } else { attempt.stop() }
        });
        Ok(Self {
            reader: client(Policy::none())?,
            writer: client(same_request)?,
            credentials,
            patience: LONGEST_WAIT,
            direct: false,
            alias: None,
        })
    }

    /// A client without a credential that is led nowhere. An answer that names another address is a result, whose `location` header the caller reads.
    ///
    /// # Errors
    ///
    /// Fails when the system's TLS setup cannot be read.
    pub fn direct() -> Result<Self> {
        let http = Self::new(None)?;
        // The reader follows nothing by itself.
        Ok(Self { writer: http.reader.clone(), direct: true, ..http })
    }

    /// The same client, which also sends these headers to the service and to no other one.
    #[must_use]
    pub fn carrying(mut self, headers: Vec<(String, String)>) -> Self {
        self.credentials.extend(headers);
        self
    }

    /// The same client, whose errors say `alias` in place of every address, for a service whose addresses are credentials.
    #[must_use]
    pub fn hiding(mut self, alias: &str) -> Self {
        self.alias = Some(alias.to_owned());
        self
    }

    /// How errors write this address.
    fn shown(&self, url: &str) -> String {
        self.alias.clone().unwrap_or_else(|| url.to_owned())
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
        !self.credentials.is_empty()
    }

    /// Whether requests carry a credential in this header.
    #[must_use]
    pub fn is_authorised_by(&self, header: &str) -> bool {
        self.credentials.iter().any(|(name, _)| name == header)
    }

    /// Sends a request, and sends it again when the server is busy or limits the rate. `prepare` adds the body and the headers that hold no secret each time. A request that only reads may be led to another server, such as the storage of a forge, and the credentials stay behind then.
    ///
    /// # Errors
    ///
    /// Fails with [`Refused`] when the server refuses, and otherwise when it cannot be reached.
    pub fn send(&self, method: &Method, url: &str, prepare: &dyn Fn(RequestBuilder) -> Result<RequestBuilder>) -> Result<Response> {
        let shown = self.shown(url);
        let mut credentials = self.credentials.as_slice();
        let mut address = url.to_owned();
        for _ in 0..=REDIRECTS {
            let response = self.exchange(method, &address, &shown, credentials, prepare)?;
            let Some(next) = led_to(method, &response).filter(|_| !self.direct) else { return Ok(response) };
            if next.origin() != response.url().origin() {
                credentials = &[];
            }
            address = next.into();
        }
        bail!("{method} {shown} was led on more than {REDIRECTS} times")
    }

    /// Sends a request to one address until there is an answer that is final. Errors write the address as `shown`.
    fn exchange(
        &self,
        method: &Method,
        address: &str,
        shown: &str,
        credentials: &[(String, String)],
        prepare: &dyn Fn(RequestBuilder) -> Result<RequestBuilder>,
    ) -> Result<Response> {
        let reads = is_read(method);
        let client = if reads { &self.reader } else { &self.writer };
        let mut attempt = 1;
        loop {
            let request =
                credentials.iter().fold(client.request(method.clone(), address), |request, (name, value)| request.header(name, value));
            let response = prepare(request)?.send().map_err(reqwest::Error::without_url);
            let response = response.with_context(|| format!("{method} {shown}"));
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
                        return Err(Refused { method: method.clone(), url: shown.to_owned(), status, message, again }.into());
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
            Ok(response) => read_from(response, &self.shown(url)).map(Some),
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
        read_from(self.send(method, url, &|request| Ok(request.json(body)))?, &self.shown(url))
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

/// Whether the request that failed with `error` never reached the server.
#[must_use]
pub fn never_arrived(error: &anyhow::Error) -> bool {
    error.chain().filter_map(|cause| cause.downcast_ref::<reqwest::Error>()).any(|cause| cause.is_connect() || cause.is_builder())
}

/// The value of an `authorization` header with a user's password.
#[must_use]
pub fn basic(username: &str, password: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}")))
}

/// Text as one part of an address's path or the value of a query parameter.
#[must_use]
pub fn encoded(text: &str) -> String {
    const RESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    utf8_percent_encode(text, RESERVED).to_string()
}

/// Reads a JSON answer.
///
/// # Errors
///
/// Fails when the answer is not JSON of this shape.
pub fn read<T: DeserializeOwned>(response: Response) -> Result<T> {
    let url = response.url().to_string();
    read_from(response, &url)
}

/// Reads a JSON answer from the address that errors write as `url`.
fn read_from<T: DeserializeOwned>(response: Response, url: &str) -> Result<T> {
    let text = response.text().map_err(|error| anyhow!("{url} stopped answering: {}", error.without_url()))?;
    let mut json = serde_json::Deserializer::from_str(&text);
    serde_path_to_error::deserialize(&mut json).with_context(|| format!("{url} answered with something unexpected"))
}

/// Whether a request with this method only reads.
fn is_read(method: &Method) -> bool {
    *method == Method::GET || *method == Method::HEAD
}

/// The address that the answer to a request that only reads leads to.
fn led_to(method: &Method, response: &Response) -> Option<reqwest::Url> {
    let location = response.headers().get("location").filter(|_| is_read(method) && response.status().is_redirection())?;
    response.url().join(location.to_str().ok()?).ok()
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
    let detail = ["/message", "/description", "/error", "/error/message", "/errors/0/detail", "/detail", "/error_description"]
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
        let answer = Http::direct().unwrap().send(&Method::GET, &format!("{url}/away/302"), &Ok).unwrap();
        assert_eq!(answer.headers()["location"], format!("{other}/there"));
        assert_eq!(*seen.lock().unwrap(), []);
        assert!(own.lock().unwrap().contains(&("PUT /there".to_owned(), true)));
        assert!(http.get::<serde_json::Value>(&format!("{url}/away/302")).is_ok());
        assert_eq!(*seen.lock().unwrap(), [("GET /there".to_owned(), false)]);
    }

    #[test]
    fn an_address_that_is_a_credential_stays_out_of_every_error() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook/s3cret", server.server_addr().to_ip().unwrap());
        let answers = std::thread::spawn(move || {
            server.recv().unwrap().respond(Response::from_string("no").with_status_code(400)).unwrap();
            server.recv().unwrap().respond(Response::from_string("not JSON")).unwrap();
        });
        let http = Http::new(Some("Bearer s3cret".to_owned())).unwrap().hiding("the webhook");
        let body = serde_json::json!({});
        let mut errors = vec![http.tell(&Method::POST, &url, Some(&body)).unwrap_err()];
        errors.push(http.json::<serde_json::Value>(&Method::POST, &url, &body).unwrap_err());
        answers.join().unwrap();
        // Nobody listens on the port of a listener that is gone.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let nobody = http.tell(&Method::POST, &format!("http://127.0.0.1:{port}/s3cret"), Some(&body)).unwrap_err();
        assert!(never_arrived(&nobody) && !never_arrived(&errors[0]));
        errors.push(nobody);
        for error in errors {
            let text = format!("{error:#} {error:?}");
            assert!(text.contains("the webhook") && !text.contains("s3cret"), "{text}");
        }
        assert!(!format!("{http:?}").contains("s3cret"));
    }

    #[test]
    fn a_credential_in_a_header_of_its_own_stays_with_its_service() {
        let (service, storage) = (Server::http("127.0.0.1:0").unwrap(), Server::http("127.0.0.1:0").unwrap());
        let url = |server: &Server| format!("http://{}/", server.server_addr().to_ip().unwrap());
        let (first, location) = (url(&service), Header::from_bytes("location", format!("{}file", url(&storage))).unwrap());
        let answers = std::thread::spawn(move || {
            let request = service.recv().unwrap();
            assert!(request.headers().iter().any(|header| header.field.equiv("job-token")));
            request.respond(Response::empty(302).with_header(location)).unwrap();
            let request = storage.recv().unwrap();
            assert!(!request.headers().iter().any(|header| header.field.equiv("job-token")));
            request.respond(Response::from_string("the file")).unwrap();
        });
        let http = Http::with_header("job-token", "s3cret".to_owned()).unwrap();
        assert_eq!(http.send(&Method::GET, &first, &Ok).unwrap().text().unwrap(), "the file");
        answers.join().unwrap();
    }
}
