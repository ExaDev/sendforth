//! A server that answers as the stores of package managers and the registries of other languages do: Chocolatey, SDKMAN, the Snap store, Maven Central, pub.dev, JSR and the proxy of Go modules.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use tiny_http::{Header, Method, Response, Server};

#[derive(Debug, Default)]
pub struct State {
    /// The packages that Chocolatey took, and whether it shows them yet.
    pub chocolatey: Vec<Vec<u8>>,
    pub reviewed: bool,
    /// The versions that SDKMAN has, by candidate, version and platform.
    pub sdkman: BTreeMap<String, Value>,
    /// What the Snap store says of the snap.
    pub snaps: Vec<Value>,
    /// The bundles that Maven Central took, and what it finds wrong with the next one.
    pub bundles: Vec<Vec<u8>>,
    pub fault: Option<&'static str>,
    /// How many of the next questions for a version are answered by a server of Maven Central that does not have it yet.
    pub behind: u32,
    /// The versions that pub.dev has, and the last archive.
    pub dart: Vec<String>,
    pub archive: Vec<u8>,
    /// The versions that JSR has, and the last package with its address and credential.
    pub jsr: Vec<String>,
    pub package: (String, String, Vec<u8>),
    /// How many of the next uploads to JSR come too soon after the ones before.
    pub limited: u32,
    /// The versions that the Go proxy has fetched, and those with a tag.
    pub fetched: Vec<String>,
    pub tagged: Vec<String>,
}

pub struct Stores {
    pub url: String,
    state: Arc<Mutex<State>>,
}

struct Request<'a> {
    method: &'a Method,
    url: &'a str,
    header: &'a dyn Fn(&'static str) -> String,
    body: &'a [u8],
}

/// The status, the body and the address to go on to.
type Answer = (u16, Vec<u8>, Option<String>);

fn ok(value: &Value) -> Answer {
    (200, value.to_string().into_bytes(), None)
}

fn refuse(status: u16) -> Answer {
    (status, json!({"message": "refused"}).to_string().into_bytes(), None)
}

/// The content of the file part of a form.
fn uploaded(body: &[u8]) -> Vec<u8> {
    let find = |text: &[u8], from: usize| body[from..].windows(text.len()).position(|window| window == text).map(|at| from + at);
    let boundary = &body[..find(b"\r\n", 0).unwrap()];
    let file = find(b"filename=", 0).unwrap();
    let start = find(b"\r\n\r\n", file).unwrap() + 4;
    let end = find(boundary, start).unwrap() - 2;
    body[start..end].to_vec()
}

impl Stores {
    pub fn start() -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let (shared, base) = (Arc::clone(&state), url.clone());
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let header = |name: &'static str| {
                    let found = request.headers().iter().find(|header| header.field.equiv(name));
                    found.map(|header| header.value.to_string()).unwrap_or_default()
                };
                let asked = Request { method: request.method(), url: request.url(), header: &header, body: &body };
                // A question that nobody expected fails the test, and must not leave the program waiting for an answer.
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| shared.lock().unwrap().answer(&base, &asked)));
                let (status, answer, location) = answer.unwrap_or_else(|_| refuse(500));
                let mut response = Response::from_data(answer).with_status_code(status);
                if let Some(location) = location {
                    response.add_header(Header::from_bytes("location", location).unwrap());
                }
                request.respond(response).ok();
            }
        });
        Self { url, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

impl State {
    fn answer(&mut self, base: &str, request: &Request<'_>) -> Answer {
        let (path, query) = request.url.split_once('?').unwrap_or((request.url, ""));
        let (store, rest) = path.trim_start_matches('/').split_once('/').unwrap();
        let authorization = (request.header)("authorization");
        match store {
            "chocolatey" => self.chocolatey(request, rest),
            "sdkman" => self.sdkman(request, rest, query, &authorization),
            "snap" => {
                assert_eq!((request.header)("snap-device-series"), "16");
                if self.snaps.is_empty() { refuse(404) } else { ok(&json!({"channel-map": self.snaps})) }
            }
            "central" => self.central(request, rest, query, &authorization),
            "maven" if self.behind > 0 => {
                self.behind -= 1;
                refuse(404)
            }
            "maven" if rest == "com/example/demo/1.1.0/demo-1.1.0.pom" && !self.bundles.is_empty() => ok(&Value::Null),
            "maven" => refuse(404),
            "pub" => self.dart(base, request, rest, &authorization),
            "jsr" => self.jsr(request, rest, query, &authorization),
            "go" => self.go(request, rest),
            _ => panic!("{} {}", request.method, request.url),
        }
    }

    fn chocolatey(&mut self, request: &Request<'_>, rest: &str) -> Answer {
        match request.method {
            Method::Get => {
                assert_eq!(rest, "api/v2/Packages(Id='demo',Version='1.3.0')");
                if self.reviewed { (200, b"<entry/>".to_vec(), None) } else { refuse(404) }
            }
            _ if (request.header)("x-nuget-apikey") != "key" => refuse(403),
            _ if !self.chocolatey.is_empty() => refuse(409),
            _ => {
                assert_eq!((request.method, rest), (&Method::Put, "api/v2/package/"));
                self.chocolatey.push(uploaded(request.body));
                (201, Vec::new(), None)
            }
        }
    }

    fn sdkman(&mut self, request: &Request<'_>, rest: &str, query: &str, authorization: &str) -> Answer {
        let sent: Value = serde_json::from_slice(request.body).unwrap_or(Value::Null);
        match (request.method, rest) {
            (Method::Post, "login") => {
                assert_eq!(sent, json!({"email": "a@example.com", "password": "secret"}));
                ok(&json!({"token": "jwt"}))
            }
            (Method::Post, "versions") if authorization == "Bearer jwt" => {
                let text = |field: &str| sent[field].as_str().unwrap().to_owned();
                self.sdkman.insert(format!("{}/{}?platform={}", text("candidate"), text("version"), text("platform")), sent.clone());
                (204, Vec::new(), None)
            }
            (Method::Get, rest) => {
                let name = rest.strip_prefix("versions/").unwrap();
                self.sdkman.get(&format!("{name}?{query}")).map_or_else(|| refuse(404), ok)
            }
            _ => refuse(401),
        }
    }

    fn central(&mut self, request: &Request<'_>, rest: &str, query: &str, authorization: &str) -> Answer {
        // base64 of `user:pass`
        if authorization != "Bearer dXNlcjpwYXNz" {
            return refuse(401);
        }
        match rest {
            "api/v1/publisher/published" => {
                assert_eq!(query, "namespace=com.example&name=demo&version=1.1.0");
                ok(&json!({"published": self.fault.is_none() && !self.bundles.is_empty()}))
            }
            "api/v1/publisher/upload" => {
                assert_eq!(query, "name=com.example%3Ademo%3A1.1.0&publishingType=AUTOMATIC");
                self.bundles.push(uploaded(request.body));
                (201, b"the-id".to_vec(), None)
            }
            "api/v1/publisher/status" => {
                assert_eq!((request.method, query), (&Method::Post, "id=the-id"));
                match self.fault {
                    Some(fault) => ok(&json!({"deploymentId": "the-id", "deploymentState": "FAILED", "errors": {"demo": [fault]}})),
                    None => ok(&json!({"deploymentId": "the-id", "deploymentState": "PUBLISHED"})),
                }
            }
            _ => panic!("{rest}"),
        }
    }

    fn dart(&mut self, base: &str, request: &Request<'_>, rest: &str, authorization: &str) -> Answer {
        match (request.method, rest) {
            (Method::Get, "api/packages/demo") => {
                let versions: Vec<Value> = self.dart.iter().map(|version| json!({"version": version})).collect();
                if versions.is_empty() { refuse(404) } else { ok(&json!({"name": "demo", "versions": versions})) }
            }
            (Method::Get, "api/packages/versions/new") if !authorization.is_empty() => {
                ok(&json!({"url": format!("{base}/pub/storage"), "fields": {"key": "value"}}))
            }
            (Method::Post, "storage") => {
                assert_eq!(authorization, "", "the other server sees the credential");
                self.archive = uploaded(request.body);
                (303, Vec::new(), Some(format!("{base}/pub/api/finish")))
            }
            (Method::Get, "api/finish") if !authorization.is_empty() => {
                self.dart.push("1.1.0".to_owned());
                ok(&json!({"success": {"message": "done"}}))
            }
            _ => refuse(401),
        }
    }

    fn jsr(&mut self, request: &Request<'_>, rest: &str, query: &str, authorization: &str) -> Answer {
        match (request.method, rest) {
            (Method::Get, "@demo/text/meta.json") => {
                let versions: serde_json::Map<String, Value> = self.jsr.iter().map(|version| (version.clone(), json!({}))).collect();
                if versions.is_empty() { refuse(404) } else { ok(&json!({"versions": versions})) }
            }
            (Method::Get, "@demo/text/1.1.0_meta.json") => ok(&json!({"manifest": {}})),
            (Method::Post, _) if self.limited > 0 => {
                self.limited -= 1;
                refuse(429)
            }
            (Method::Post, "api/scopes/demo/packages/text/versions/1.1.0") => {
                assert_eq!((request.header)("content-encoding"), "gzip");
                self.package = (query.to_owned(), authorization.to_owned(), request.body.to_vec());
                ok(&json!({"id": "7", "status": "pending", "error": null}))
            }
            (Method::Get, "api/publish_status/7") => match self.fault {
                Some(fault) => ok(&json!({"id": "7", "status": "failure", "error": {"code": "x", "message": fault}})),
                None => {
                    self.jsr.push("1.1.0".to_owned());
                    ok(&json!({"id": "7", "status": "success", "error": null}))
                }
            },
            _ => panic!("{} {rest}", request.method),
        }
    }

    fn go(&mut self, request: &Request<'_>, rest: &str) -> Answer {
        let what = rest.strip_prefix("example.com/!demo/@v/").unwrap();
        if what == "list" {
            return (200, self.fetched.join("\n").into_bytes(), None);
        }
        let version = what.strip_suffix(".info").unwrap().to_owned();
        if (request.header)("disable-module-fetch") != "true" && self.tagged.contains(&version) && !self.fetched.contains(&version) {
            self.fetched.push(version.clone());
        }
        if self.fetched.contains(&version) { ok(&json!({"Version": version})) } else { refuse(404) }
    }
}
